//! Hostile host tests (spec `isolation`): the dispatcher driven the way an
//! attacker in a cell would, with any call number and any arguments, against
//! an address space that shares a kernel half (as x86_64 cells do) holding
//! kernel tables, data and code. Whatever the cell asks, the kernel must not
//! panic, must answer with a value or a Linux `errno`, and must leave every
//! byte of its own memory and tables as it was.

use super::*;
use proptest::prelude::*;
use rhizo_cell::testing::{CountingFrames, LOCKED};
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::paging::{Aarch64, PageSize, X86_64};

mod turns;

/// Services that take whatever a cell gives and count it.
#[derive(Default)]
struct Quiet {
    printed: usize,
    logged: usize,
    clock: u64,
    /// Bytes cells may still take.
    room: u64,
    /// Whether a long call is to give up the CPU.
    wanted: bool,
}

impl Console for Quiet {
    fn write_bytes(&mut self, bytes: &[u8]) {
        self.printed += bytes.len();
    }
}

impl Services for Quiet {
    fn log(&mut self, _: fmt::Arguments<'_>) {
        self.logged += 1;
    }
    fn monotonic_ns(&mut self) -> u64 {
        self.clock += 1_000;
        self.clock
    }
    fn realtime_ns(&mut self) -> u64 {
        self.monotonic_ns()
    }
    fn random(&mut self, out: &mut [u8]) {
        out.fill(0x5a);
    }
    fn can_store(&mut self, bytes: u64, _holds: u64) -> bool {
        assert!(!LOCKED.get(), "room asked for under a lock");
        let ok = bytes <= self.room;
        if ok {
            self.room -= bytes;
        }
        ok
    }
    fn set_aside(&mut self, bytes: u64, _: u64, _: u64, _: u64) -> bool {
        assert!(!LOCKED.get(), "room asked for under a lock");
        bytes <= self.room
    }
    fn release(&mut self) {}
    fn wanted(&mut self, _: u32) -> bool {
        self.wanted
    }
}

/// Kernel addresses: the start of the direct map (a 4 KiB page of kernel
/// data and a 2 MiB one) and the kernel image.
const KERNEL_DATA: u64 = 0xffff_8000_0000_0000;
const KERNEL_LARGE: u64 = 0xffff_8000_0020_0000;
const KERNEL_TEXT: u64 = 0xffff_ffff_8000_0000;
/// One writable and one read-only page of the cell, and its heap start.
const DATA: u64 = 0x10_0000;
const RO: u64 = 0x11_0000;
const HEAP: u64 = 0x20_0000;
/// What kernel data holds.
const SECRET: u64 = 0x5ec2_e75e_c2e7_5ec2;
/// The cell's file, open as descriptor 3.
const FILE_FD: u64 = 3;

/// Frames of the kernel, from a range of their own.
struct KernelFrames {
    next: u64,
    given: Vec<u64>,
}

impl KernelFrames {
    fn take(&mut self) -> Option<u64> {
        let frame = self.next;
        self.next += FRAME_SIZE;
        self.given.push(frame);
        Some(frame)
    }
}

/// The sockets, locked before a crew's files and never while they are held.
#[derive(Default)]
struct Net {
    net: rhizo_net::Net,
    /// What happens as a call asks for them.
    first: Option<Box<dyn FnMut()>>,
}

impl Sockets for Net {
    fn net(&mut self) -> &mut rhizo_net::Net {
        assert!(!LOCKED.get(), "sockets asked for under a lock");
        if let Some(mut first) = self.first.take() {
            first();
        }
        &mut self.net
    }
}

impl core::ops::Deref for Net {
    type Target = rhizo_net::Net;
    fn deref(&self) -> &rhizo_net::Net {
        &self.net
    }
}

impl core::ops::DerefMut for Net {
    fn deref_mut(&mut self) -> &mut rhizo_net::Net {
        &mut self.net
    }
}

type Member = rhizo_fs::Process<Crew>;
/// What a call of a [`Machine`] is given, its files `T`.
type Given<'a, F, T> = Context<
    'a,
    F,
    FakePhysicalMemory,
    RecordingTlb,
    CountingFrames,
    (Quiet, Net, Ranges, PageCache, T),
>;

/// The lock of a crew's files.
struct Crew(std::sync::Mutex<rhizo_fs::Crew>);

std::thread_local! {
    /// What another process does each time the lock is free.
    static BETWEEN: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

std::thread_local! {
    /// While this thread has a crew's lock, the file blocks it allocated and
    /// freed.
    static HELD: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The system allocator, which counts file blocks in [`HELD`].
struct Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

fn count_block(layout: std::alloc::Layout) {
    if (layout.size(), layout.align()) == (rhizo_fs::BLOCK, 1)
        && let Ok(Some(blocks)) = HELD.try_with(std::cell::Cell::get)
    {
        HELD.set(Some(blocks + 1));
    }
}

// SAFETY: every call goes to the system allocator unchanged; counting
// allocates nothing.
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        count_block(layout);
        // SAFETY: the caller's contract is the system allocator's.
        unsafe { std::alloc::System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        count_block(layout);
        // SAFETY: `ptr` came from `alloc` above, with this layout.
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }
}

impl rhizo_fs::CrewLock for Crew {
    fn with<R>(&self, f: impl FnOnce(&mut rhizo_fs::Crew) -> R) -> R {
        let other = BETWEEN.take();
        if let Some(mut other) = other {
            other();
            BETWEEN.set(Some(other));
        }
        let mut crew = self.0.try_lock().expect("one piece at a time");
        HELD.set(Some(0));
        LOCKED.set(true);
        let done = f(&mut crew);
        LOCKED.set(false);
        let blocks = HELD.replace(None);
        assert_eq!(blocks, Some(0), "file blocks allocated or freed in a piece");
        done
    }

    fn into_inner(self) -> rhizo_fs::Crew {
        self.0.into_inner().unwrap()
    }
}

/// A cell and the kernel around it.
struct Machine<F> {
    cell: Cell,
    abi: Abi,
    mem: FakePhysicalMemory,
    tlb: RecordingTlb,
    frames: CountingFrames,
    services: Quiet,
    fs: rhizo_fs::Fs,
    /// In place of `fs`, once the cell is a [crew](Self::becomes_a_crew).
    process: Option<rhizo_fs::Process<Crew>>,
    net: Net,
    pages: PageCache,
    /// Keeps write-or-execute ranges; never backs a page (the frames
    /// here are counted).
    pager: Ranges,
    /// Every kernel frame: its tables, data, code and both ends of its
    /// 2 MiB page.
    kernel: Vec<u64>,
    format: core::marker::PhantomData<F>,
}

impl<F: EntryFormat> Machine<F> {
    /// A cell of `arch`; its root shares the kernel half when `shared` (as
    /// on x86_64).
    fn new(arch: Arch, shared: bool) -> Self {
        let mut mem = FakePhysicalMemory::new();
        let mut k = KernelFrames {
            next: 0x1000_0000_0000,
            given: Vec::new(),
        };
        let kernel = PageTable::<F>::new(&mut mem, &mut || k.take()).unwrap();
        let rw = PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
        let data = k.take().unwrap();
        let text = k.take().unwrap();
        let large = 0x1000_4000_0000;
        let mut take = || k.take();
        kernel
            .map(&mut mem, &mut take, KERNEL_DATA, data, PageSize::Small, rw)
            .unwrap();
        kernel
            .map(
                &mut mem,
                &mut take,
                KERNEL_LARGE,
                large,
                PageSize::Large,
                rw,
            )
            .unwrap();
        kernel
            .map(
                &mut mem,
                &mut take,
                KERNEL_TEXT,
                text,
                PageSize::Small,
                PageFlags::empty(),
            )
            .unwrap();
        let mut kernel_frames = k.given;
        kernel_frames.extend([large, large + LARGE_PAGE_SIZE - FRAME_SIZE]);
        for &frame in &kernel_frames {
            for i in 0..FRAME_SIZE / 8 {
                if mem.read_u64(frame + i * 8) == 0 {
                    mem.write_u64(frame + i * 8, SECRET);
                }
            }
        }

        let mut frames = CountingFrames::new(1 << 20);
        frames.limit = 192;
        let mut tlb = RecordingTlb::default();
        let pt = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
        if shared {
            pt.share_upper_half(&mut mem, &kernel);
        }
        let user = PageFlags::USER | PageFlags::NO_EXECUTE;
        let user_rw = user | PageFlags::WRITABLE;
        space::map_anonymous(
            &pt,
            &mut mem,
            &mut tlb,
            &mut frames,
            DATA,
            FRAME_SIZE,
            user_rw,
        )
        .unwrap();
        space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, RO, FRAME_SIZE, user).unwrap();
        let mut fs = rhizo_fs::Fs::new();
        fs.put_file(b"/f", &[7; 5000]).unwrap();
        fs.symlink(b"f", None, b"/l").unwrap();
        let how = rhizo_fs::OpenFlags {
            read: true,
            write: true,
            create: false,
            exclusive: false,
            truncate: false,
            append: false,
            directory: false,
            nofollow: false,
        };
        assert_eq!(fs.open(None, b"/f", how, 2).unwrap() as u64, FILE_FD);
        Self {
            cell: Cell {
                domain: 9, // a root's domain is its identifier
                ..Cell::new(9, pt.root(), 0x40_0000, STACK_TOP - 64, HEAP)
            },
            abi: Abi::new(arch),
            mem,
            tlb,
            frames,
            services: Quiet {
                room: 4 << 20, // a socket of each kind, and refusals after
                ..Quiet::default()
            },
            fs,
            process: None,
            net: Net::default(),
            pages: PageCache::new(),
            pager: Ranges::default(),
            kernel: kernel_frames,
            format: core::marker::PhantomData,
        }
    }

    /// Opens, with the cell's own calls, a descriptor of every kind after
    /// its file's: both ends of a pair of Unix sockets and of a pipe with
    /// bytes waiting, a listening TCP socket, a UDP socket, an event
    /// counter, an `epoll` instance, a directory and a fresh TCP socket;
    /// and makes a directory to remove. The page holds [`SHAPES`] already.
    fn open_every_kind(&mut self) {
        for (x86, args) in [
            (53, [1, 1, 0, FDS, 0, 0]),                // socketpair
            (293, [FDS, 0, 0, 0, 0, 0]),               // pipe2
            (41, [2, 1, 0, 0, 0, 0]),                  // socket, TCP
            (50, [TCP, 4, 0, 0, 0, 0]),                // listen
            (41, [2, 2, 0, 0, 0, 0]),                  // socket, UDP
            (290, [1, 0, 0, 0, 0, 0]),                 // eventfd2
            (291, [0; 6]),                             // epoll_create1
            (257, [AT_FDCWD, ROOT, 0, 0, 0, 0]),       // openat
            (41, [2, 1, 0, 0, 0, 0]),                  // socket, TCP
            (258, [AT_FDCWD, SUBDIR, 0o755, 0, 0, 0]), // mkdirat
            (1, [PAIR, PATH, 8, 0, 0, 0]),             // write
            (1, [PIPE_IN, PATH, 8, 0, 0, 0]),          // write
        ] {
            let nr = same_call(x86, self.abi.arch).unwrap();
            let (outcome, result) = self.call(nr, args);
            assert!(outcome == Outcome::Resume && result >= 0, "{x86}: {result}");
        }
    }

    /// Puts [`SHAPES`] and `words` in the cell's page.
    fn fill(&mut self, words: &[u64]) {
        let at = self.pt_translate(DATA).unwrap().phys;
        for (i, &word) in SHAPES.iter().chain(words).enumerate() {
            self.mem.write_u64(at + i as u64 * 8, word);
        }
    }

    /// Every word of every kernel frame.
    fn kernel_memory(&self) -> Vec<u64> {
        self.kernel
            .iter()
            .flat_map(|&f| (0..FRAME_SIZE / 8).map(move |i| f + i * 8))
            .map(|at| self.mem.read_u64(at))
            .collect()
    }

    /// Runs call `nr` with `args`; returns how it ended and the result
    /// register.
    fn call(&mut self, nr: u64, args: [u64; 6]) -> (Outcome, i64) {
        let regs = &mut self.cell.regs_mut().gpr;
        match self.abi.arch {
            Arch::Aarch64 => {
                regs[8] = nr;
                regs[..6].copy_from_slice(&args);
            }
            Arch::X86_64 => {
                regs[0] = nr;
                for (&slot, v) in [5, 4, 3, 9, 7, 8].iter().zip(args) {
                    regs[slot] = v;
                }
            }
        }
        let outcome = if let Some(mut process) = self.process.take() {
            let outcome = self.handle(&mut process);
            self.process = Some(process);
            outcome
        } else {
            let mut fs = core::mem::take(&mut self.fs);
            let outcome = self.handle(&mut fs);
            self.fs = fs;
            outcome
        };
        // A call waiting on descriptors runs again as the next one. The
        // kernel looks for such a wait only after `Block`.
        if let rhizo_cell::threads::Wait::Io { .. } = self.cell.threads.current().wait {
            assert_eq!(outcome, Outcome::Block);
            self.cell.threads.current_mut().wait = rhizo_cell::threads::Wait::Ready;
        }
        (outcome, self.cell.regs().gpr[0] as i64)
    }

    /// The call in the registers, on `files`.
    fn handle(&mut self, files: &mut impl Files) -> Outcome {
        self.on_files(files, |abi, cell, cx| abi.handle(cell, cx))
    }

    /// Runs `f` with the files of the process it is.
    fn with<R>(
        &mut self,
        f: impl FnOnce(&mut Abi, &mut Cell, &mut Given<'_, F, Member>) -> R,
    ) -> R {
        let mut process = self.process.take().unwrap();
        let done = self.on_files(&mut process, f);
        self.process = Some(process);
        done
    }

    fn on_files<T: Files, R>(
        &mut self,
        files: &mut T,
        f: impl FnOnce(&mut Abi, &mut Cell, &mut Given<'_, F, T>) -> R,
    ) -> R {
        let mut cx = Context {
            pt: PageTable::<F>::from_root(self.cell.root),
            mem: &mut self.mem,
            tlb: &mut self.tlb,
            frames: &mut self.frames,
            services: &mut self.services,
            fs: files,
            net: &mut self.net,
            deadline: None,
            pager: &mut self.pager,
            pages: &mut self.pages,
        };
        f(&mut self.abi, &mut self.cell, &mut cx)
    }

    /// The cell is the first process of a crew from now on.
    fn becomes_a_crew(&mut self) {
        let fs = core::mem::take(&mut self.fs);
        self.process = Some(rhizo_fs::Process::first(fs, |crew| Crew(crew.into())));
    }

    fn pt_translate(&self, virt: u64) -> Option<rhizo_mm::paging::Translation> {
        PageTable::<F>::from_root(self.cell.root).translate(&self.mem, virt)
    }

    /// Ends the cell: every frame it was given comes back.
    fn end(mut self) {
        let pt = PageTable::<F>::from_root(self.cell.root);
        space::destroy(pt, &mut self.mem, &mut self.frames);
        self.pages.trim(&mut self.frames);
        assert_eq!(
            self.frames.outstanding(),
            0,
            "every frame of the cell is back"
        );
    }
}

/// Any argument a hostile cell might pass: random words, edge values, kernel
/// and non-canonical addresses, its own pages, negative descriptors and huge
/// lengths.
fn arg() -> impl Strategy<Value = u64> {
    prop_oneof![
        any::<u64>(),
        0u64..=4096,
        0u64..8,
        (-4096i64..0).prop_map(|v| v as u64),
        0xffff_8000_0000_0000u64..=u64::MAX,
        0x0000_8000_0000_0000u64..0xffff_8000_0000_0000,
        0u64..0x0000_8000_0000_0000,
        DATA..DATA + FRAME_SIZE,
        (1u32..64).prop_map(|s| 1u64 << s),
        (0u64..512).prop_map(|i| DATA + i * 8),
        prop::sample::select(vec![
            0,
            u64::MAX,
            KERNEL_DATA,
            KERNEL_LARGE,
            KERNEL_TEXT,
            KERNEL_DATA + FRAME_SIZE - 8,
            0x0000_7fff_ffff_f000,
            0x0000_8000_0000_0000,
            0x8000_0000_0000_0000,
            MMAP_BASE,
            DATA,
            DATA + FRAME_SIZE - 1,
            RO,
            FILE_FD,
            AT_FDCWD,
            LARGE_PAGE_SIZE,
        ]),
    ]
}

/// The numbers of `arch`'s implemented calls, as its decoder has them: a
/// new call is among them from its first day.
fn implemented(arch: Arch) -> Vec<u64> {
    (0..1024).filter(|&nr| arch.decode(nr).is_some()).collect()
}

/// The number on `arch` of the call x86_64 numbers `nr`, if it has it.
fn same_call(nr: u64, arch: Arch) -> Option<u64> {
    let call = Arch::X86_64.decode(nr);
    let mut all = implemented(arch).into_iter();
    all.find(|&n| arch.decode(n) == call)
}

/// Any call number: mostly implemented ones, some never assigned.
fn number(arch: Arch) -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => prop::sample::select(implemented(arch)),
        1 => any::<u64>(),
        1 => 0u64..100_000,
    ]
}

/// What [`Machine::fill`] puts at the start of the cell's page, a word
/// each; the rest is random.
const SHAPES: [u64; 40] = {
    let mut w = [0; 40];
    w[0] = u64::from_le_bytes(*b"/f\0\0\0\0\0\0"); // PATH
    w[1] = u64::from_le_bytes(*b"/new\0\0\0\0"); // NEW
    w[2] = u64::from_le_bytes(*b"/\0\0\0\0\0\0\0"); // ROOT
    w[3] = 2 | 0x5000 << 16 | 0x0100_007f << 32; // INET: 127.0.0.1:80
    w[6] = 16; // LEN
    w[7] = SPARE; // IOV
    w[8] = 64;
    w[9] = u64::from_le_bytes(*b"/d\0/l\0\0\0"); // SUBDIR, LINK
    (w[12], w[13]) = (IOV, 1); // MSG
    w[18] = 100_000; // TIME: 0.1 ms, or 0.1 s where it is a `timeval`
    w[20] = 1 << 10; // SET: a signal
    w[21] = 1; // EVENT: readable
    w[23] = FILE_FD | 1 << 32; // POLL
    w[24] = 0x0005_0f00; // CLONE: a thread's flags
    (w[29], w[30]) = (SPARE, 256); // its stack
    (w[35], w[36], w[37]) = (0x40_0000, 0x0400_0000, 0x40_0000); // ACTION
    w
};
const PATH: u64 = DATA;
const NEW: u64 = DATA + 8;
const ROOT: u64 = DATA + 2 * 8;
const INET: u64 = DATA + 3 * 8;
const LEN: u64 = DATA + 6 * 8;
const IOV: u64 = DATA + 7 * 8;
const MSG: u64 = DATA + 10 * 8;
const TIME: u64 = DATA + 17 * 8;
const SET: u64 = DATA + 20 * 8;
const EVENT: u64 = DATA + 21 * 8;
const POLL: u64 = DATA + 23 * 8;
const CLONE: u64 = DATA + 24 * 8;
const ACTION: u64 = DATA + 35 * 8;
const SUBDIR: u64 = DATA + 9 * 8;
const LINK: u64 = SUBDIR + 3;
/// Room of the cell's own, for results.
const SPARE: u64 = DATA + 2048;
/// Where [`Machine::open_every_kind`] gets its descriptors.
const FDS: u64 = DATA + 4088;

// The descriptors [`Machine::open_every_kind`] opens after [`FILE_FD`].
const PAIR: u64 = 4;
const PEER: u64 = 5;
const PIPE: u64 = 6;
const PIPE_IN: u64 = 7;
const TCP: u64 = 8;
const UDP: u64 = 9;
const COUNTER: u64 = 10;
const EPOLL: u64 = 11;
const DIR: u64 = 12;
const STREAM: u64 = 13;

/// Calls (x86_64 numbers) that get past the checks of their arguments, for
/// [`calls`] to spoil one or two of them.
#[rustfmt::skip]
const SOUND: &[(u64, [u64; 6])] = &[
    (0, [FILE_FD, SPARE, 64, 0, 0, 0]), (0, [PIPE, SPARE, 64, 0, 0, 0]), // read
    (1, [FILE_FD, SPARE, 64, 0, 0, 0]), (1, [PIPE_IN, SPARE, 64, 0, 0, 0]), // write
    (0, [COUNTER, SPARE, 8, 0, 0, 0]), (1, [COUNTER, LEN, 8, 0, 0, 0]),
    (2, [PATH, 0, 0, 0, 0, 0]), (4, [PATH, SPARE, 0, 0, 0, 0]), // open, stat
    (3, [PEER, 0, 0, 0, 0, 0]), (5, [FILE_FD, SPARE, 0, 0, 0, 0]), // close, fstat
    (6, [PATH, SPARE, 0, 0, 0, 0]), (7, [POLL, 1, 0, 0, 0, 0]), // lstat, poll
    (88, [PATH, NEW, 0, 0, 0, 0]), (89, [LINK, SPARE, 64, 0, 0, 0]), // symlink, readlink
    (266, [PATH, AT_FDCWD, NEW, 0, 0, 0]), (267, [AT_FDCWD, LINK, SPARE, 64, 0, 0]), // symlinkat, readlinkat
    (8, [FILE_FD, 9, 0, 0, 0, 0]), // lseek
    (9, [0, 0x3000, 3, 0x22, u64::MAX, 0]), (9, [0, 0x1000, 1, 2, FILE_FD, 0]), // mmap
    (10, [DATA, 0x1000, 3, 0, 0, 0]), (11, [HEAP, 0x1000, 0, 0, 0, 0]), // mprotect, munmap
    (12, [HEAP + 0x3000, 0, 0, 0, 0, 0]), // brk
    (13, [10, ACTION, 0, 8, 0, 0]), (14, [0, SET, SPARE, 8, 0, 0]), // rt_sigaction, _procmask
    (15, [0; 6]), (16, [TCP, 0x5421, LEN, 0, 0, 0]), // rt_sigreturn, ioctl
    (17, [FILE_FD, SPARE, 64, 0, 0, 0]), (18, [FILE_FD, SPARE, 64, 0, 0, 0]), // pread, pwrite
    (19, [FILE_FD, IOV, 1, 0, 0, 0]), (20, [FILE_FD, IOV, 1, 0, 0, 0]), // readv, writev
    (21, [PATH, 0, 0, 0, 0, 0]), (22, [SPARE, 0, 0, 0, 0, 0]), // access, pipe
    (23, [0, 0, 0, 0, TIME, 0]), (28, [DATA, 0x1000, 3, 0, 0, 0]), // select, madvise
    (32, [TCP, 0, 0, 0, 0, 0]), (33, [PAIR, 20, 0, 0, 0, 0]), // dup, dup2
    (35, [TIME, 0, 0, 0, 0, 0]), (41, [2, 1, 0, 0, 0, 0]), // nanosleep, socket
    (42, [UDP, INET, 16, 0, 0, 0]), // connect
    (43, [TCP, SPARE, LEN, 0, 0, 0]), (288, [TCP, SPARE, LEN, 0x800, 0, 0]), // accept, accept4
    (44, [PAIR, SPARE, 64, 0, 0, 0]), (44, [UDP, SPARE, 64, 0, INET, 16]), // sendto
    (45, [PEER, SPARE, 64, 0x40, SPARE, LEN]), // recvfrom
    (46, [PAIR, MSG, 0, 0, 0, 0]), (47, [PEER, MSG, 0x40, 0, 0, 0]), // sendmsg, recvmsg
    (48, [PAIR, 1, 0, 0, 0, 0]), (49, [UDP, INET, 16, 0, 0, 0]), // shutdown, bind
    (49, [STREAM, INET, 16, 0, 0, 0]), (50, [TCP, 4, 0, 0, 0, 0]), // bind, listen
    (51, [UDP, SPARE, LEN, 0, 0, 0]), (52, [PAIR, SPARE, LEN, 0, 0, 0]), // getsockname, _peername
    (53, [1, 1, 0, SPARE, 0, 0]), (54, [TCP, 1, 2, LEN, 4, 0]), // socketpair, setsockopt
    (55, [TCP, 1, 4, SPARE, LEN, 0]), (56, [0x0005_0f00, SPARE + 256, 0, 0, 0, 0]), // getsockopt, clone
    (435, [CLONE, 88, 0, 0, 0, 0]), (62, [9, 17, 0, 0, 0, 0]), // clone3, kill
    (200, [9, 17, 0, 0, 0, 0]), (234, [9, 9, 17, 0, 0, 0]), // tkill, tgkill
    (72, [FILE_FD, 3, 0, 0, 0, 0]), (77, [FILE_FD, 9000, 0, 0, 0, 0]), // fcntl, ftruncate
    (217, [DIR, SPARE, 1024, 0, 0, 0]), (79, [SPARE, 64, 0, 0, 0, 0]), // getdents64, getcwd
    (80, [ROOT, 0, 0, 0, 0, 0]), (82, [PATH, NEW, 0, 0, 0, 0]), // chdir, rename
    (83, [NEW, 0o755, 0, 0, 0, 0]), (84, [SUBDIR, 0, 0, 0, 0, 0]), // mkdir, rmdir
    (87, [PATH, 0, 0, 0, 0, 0]), (127, [SPARE, 8, 0, 0, 0, 0]), // unlink, rt_sigpending
    (128, [SET, SPARE, TIME, 8, 0, 0]), (130, [SET, 8, 0, 0, 0, 0]), // rt_sigtimedwait, _suspend
    (131, [0, SPARE, 0, 0, 0, 0]), (157, [15, PATH, 0, 0, 0, 0]), // sigaltstack, prctl
    (202, [SPARE, 0x80, 0, TIME, 0, 0]), (202, [SPARE, 0x81, 1, 0, 0, 0]), // futex
    (204, [0, 128, SPARE, 0, 0, 0]), (228, [1, SPARE, 0, 0, 0, 0]), // sched_getaffinity, clock_gettime
    (230, [1, 0, TIME, 0, 0, 0]), (232, [EPOLL, SPARE, 4, 0, 0, 0]), // clock_nanosleep, epoll_wait
    (233, [EPOLL, 1, PAIR, EVENT, 0, 0]), (233, [EPOLL, 1, TCP, EVENT, 0, 0]), // epoll_ctl
    (281, [EPOLL, SPARE, 4, 0, 0, 0]), (290, [1, 0, 0, 0, 0, 0]), // epoll_pwait, eventfd2
    (257, [AT_FDCWD, PATH, 2, 0, 0, 0]), (257, [AT_FDCWD, NEW, 0x42, 0, 0, 0]), // openat
    (257, [AT_FDCWD, ROOT, 0x10000, 0, 0, 0]), (258, [AT_FDCWD, NEW, 0o755, 0, 0, 0]), // mkdirat
    (262, [AT_FDCWD, PATH, SPARE, 0, 0, 0]), (263, [AT_FDCWD, PATH, 0, 0, 0, 0]), // newfstatat, unlinkat
    (264, [AT_FDCWD, PATH, AT_FDCWD, NEW, 0, 0]), (269, [AT_FDCWD, PATH, 0, 0, 0, 0]), // renameat, faccessat
    (316, [AT_FDCWD, PATH, AT_FDCWD, NEW, 1, 0]), (439, [AT_FDCWD, PATH, 0, 0, 0, 0]), // renameat2, faccessat2
    (270, [0, 0, 0, 0, TIME, 0]), (271, [POLL, 1, TIME, 0, 0, 0]), // pselect6, ppoll
    (436, [TCP, 90, 4, 0, 0, 0]), (436, [60, 90, 0, 0, 0, 0]), // close_range
    (291, [0; 6]), (292, [FILE_FD, 21, 0, 0, 0, 0]), (293, [SPARE, 0, 0, 0, 0, 0]), // epoll_create1, dup3, pipe2
    (302, [0, 3, 0, SPARE, 0, 0]), (318, [SPARE, 64, 0, 0, 0, 0]), // prlimit64, getrandom
    (332, [AT_FDCWD, PATH, 0, 0x7ff, SPARE, 0]), (63, [SPARE, 0, 0, 0, 0, 0]), // statx, uname
];

type Call = (u64, [u64; 6]);

/// Calls of any number with any arguments, and as many [`SOUND`] ones, each
/// with up to two arguments replaced by any.
fn calls(arch: Arch) -> impl Strategy<Value = Vec<Call>> {
    let sound = SOUND
        .iter()
        .filter_map(|&(nr, args)| Some((same_call(nr, arch)?, args)));
    let spoilt = (
        prop::sample::select(sound.collect::<Vec<Call>>()),
        prop::collection::vec((0..6usize, arg()), 0..3),
    )
        .prop_map(|((nr, mut args), spoil)| {
            for (i, by) in spoil {
                args[i] = by;
            }
            (nr, args)
        });
    let any = (number(arch), [arg(), arg(), arg(), arg(), arg(), arg()]);
    prop::collection::vec(prop_oneof![spoilt, any], 1..40)
}

/// The words [`Machine::fill`] puts after [`SHAPES`].
fn page() -> impl Strategy<Value = Vec<u64>> {
    let word = prop_oneof![0u64..24, any::<u64>(), arg()];
    prop::collection::vec(word, 512 - SHAPES.len())
}

/// Runs `calls` in a fresh machine and checks the kernel's promises: every
/// result is a value or an errno, kernel memory is as before (a change would
/// stay, so it is compared once at the end), the kernel's messages are
/// bounded, and every frame comes back.
fn survive<F: EntryFormat>(arch: Arch, shared: bool, page: &[u64], calls: &[Call]) {
    let mut m = Machine::<F>::new(arch, shared);
    m.fill(page);
    m.open_every_kind();
    survive_in(m, calls);
}

/// [`survive`] in machine `m`.
fn survive_in<F: EntryFormat>(mut m: Machine<F>, calls: &[(u64, [u64; 6])]) {
    let kernel = m.kernel_memory();
    let mut numbers = Vec::new();
    for &(nr, args) in calls {
        let (outcome, result) = m.call(nr, args);
        numbers.push(nr);
        if outcome == Outcome::Resume {
            assert!(
                result >= -4095,
                "call {nr} {args:x?}: {result} is neither a value nor an errno"
            );
        }
        if let Outcome::Exit(_) = outcome {
            break;
        }
    }
    assert!(m.kernel_memory() == kernel, "kernel memory changed");
    // Never writable and executable (spec `virtual-memory`, `node-jit`).
    let pt = PageTable::<F>::from_root(m.cell.root);
    pt.for_each_lower_leaf(&m.mem, &mut |virt, _, _, f| {
        assert!(!(f.is_writable() && f.is_executable()), "W+X at {virt:#x}");
    });
    numbers.sort_unstable();
    numbers.dedup();
    assert!(
        m.services.logged <= numbers.len(),
        "{} kernel messages for {} distinct calls",
        m.services.logged,
        numbers.len()
    );
    m.end();
}

proptest! {
    #[test]
    fn x86_64_cells_cannot_hurt_the_kernel(page in page(), calls in calls(Arch::X86_64)) {
        survive::<X86_64>(Arch::X86_64, true, &page, &calls);
    }

    #[test]
    fn aarch64_cells_cannot_hurt_the_kernel(page in page(), calls in calls(Arch::Aarch64)) {
        survive::<Aarch64>(Arch::Aarch64, false, &page, &calls);
    }

    /// The only process of a crew gets from every call what a cell that is
    /// none gets. Without a second number for a file: `epoll` lets go of
    /// what it watches there with the file, and in a cell that is no crew
    /// with the number.
    #[test]
    fn a_process_alone_in_its_crew_is_as_a_cell(page in page(), calls in calls(Arch::X86_64)) {
        const DUPS: [u64; 4] = [32, 33, 72, 292]; // dup, dup2, fcntl, dup3
        let mut both = [false, true].map(|crew| {
            let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
            m.fill(&page);
            m.open_every_kind();
            if crew {
                m.becomes_a_crew();
            }
            m
        });
        for (nr, args) in calls.into_iter().filter(|(nr, _)| !DUPS.contains(nr)) {
            let [cell, process] = both.each_mut().map(|m| m.call(nr, args));
            prop_assert_eq!(cell, process, "call {} {:x?}", nr, args);
            if let Outcome::Exit(_) = cell.0 {
                break;
            }
        }
        let [cell, process] = both.each_ref().map(|m| m.frames.outstanding());
        prop_assert_eq!(cell, process, "frames");
        both.into_iter().for_each(Machine::end);
    }

    /// Two processes of a crew change the same files, which another cell
    /// shares, the second whenever the first lets go of them: what each
    /// counts is what it changed, and together they count what there is.
    #[test]
    fn what_two_processes_change_is_counted_once(
        page in page(),
        calls in calls(Arch::X86_64),
        other in prop::collection::vec(any::<u8>(), 200),
    ) {
        // Without calls for threads, which count too, and those that end the
        // cell or its program.
        const APART: [u64; 7] = [15, 56, 59, 60, 231, 322, 435];
        const START: u64 = 1 << 40;
        let holds = |fs: &rhizo_fs::Fs| {
            let counted = files_hold(fs) + fs.lent();
            counted as i64 - fs.uncounted() as i64
        };
        let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
        m.fill(&page);
        m.open_every_kind();
        (m.frames.kernel, m.frames.metered) = (START, Some((0, 1 << 30)));
        let _shares = m.fs.clone();
        m.fs.own();
        let had = holds(&m.fs);
        m.becomes_a_crew();
        let process = m.process.as_mut().unwrap().fork(2).unwrap();
        let second = Other { process, counted: 0 };
        let second = std::rc::Rc::new(std::cell::RefCell::new(second));
        let (mut all, beside) = (other.into_iter().cycle(), second.clone());
        BETWEEN.set(Some(Box::new(move || {
            beside.borrow_mut().change(all.next().unwrap());
        })));
        for (nr, args) in calls.into_iter().filter(|(nr, _)| !APART.contains(nr)) {
            if let (Outcome::Exit(_), _) = m.call(nr, args) {
                BETWEEN.set(None);
                return Ok(()); // by a signal
            }
        }
        BETWEEN.set(None);
        let mut second = std::rc::Rc::into_inner(second).unwrap().into_inner();
        second.run(|t| t.close_range(0, u32::MAX));
        prop_assert!(second.process.leave().is_none());
        m.call(436, [0, u64::from(u32::MAX), 0, 0, 0, 0]); // close_range
        let mut first = m.process.take().unwrap();
        first.close_all().unwrap();
        let fs = first.leave().expect("the last");
        let signals = m.cell.signals.as_ref().map_or(0, |s| s.bytes());
        let counted = (m.frames.kernel - signals) as i64 - START as i64 + second.counted;
        prop_assert_eq!(counted, holds(&fs) - had);
        m.fs = fs;
        m.end();
    }

    /// Every call of [`pointer_calls`] answers `EFAULT` for one outside the
    /// cell: in the kernel half, non-canonical, the last page of the lower
    /// half, or simply unmapped.
    #[test]
    fn pointers_outside_the_cell_give_efault(
        p in prop_oneof![
            0xffff_8000_0000_0000u64..=u64::MAX,
            USER_END..0xffff_8000_0000_0000,
            prop::sample::select(vec![KERNEL_DATA, KERNEL_LARGE, KERNEL_TEXT, USER_END]),
            0x1000u64..0x8_0000,
        ],
        n in 1u64..=1 << 20,
    ) {
        for (arch, shared) in [(Arch::X86_64, true), (Arch::Aarch64, false)] {
            let mut m = Machine::<X86_64>::new(arch, shared);
            m.fill(&[]);
            m.open_every_kind();
            let kernel = m.kernel_memory();
            for (a64, x86, args) in pointer_calls(p, n) {
                let nr = if arch == Arch::Aarch64 { a64 } else { x86 };
                let (_, result) = m.call(nr, args);
                prop_assert_eq!(result, -EFAULT, "call {} {:x?}", nr, args);
            }
            prop_assert!(m.kernel_memory() == kernel, "kernel memory changed");
            m.end();
        }
    }
}

/// Another process of the crew of a [`Machine`], which changes the same
/// files without its calls, and counts as they do.
struct Other {
    process: rhizo_fs::Process<Crew>,
    /// The bytes it has counted.
    counted: i64,
}

impl Other {
    /// Runs `op` as `Context::copying` does and counts what it changed.
    fn run<R>(&mut self, mut op: impl FnMut(&mut rhizo_fs::Tables) -> rhizo_fs::Result<R>) {
        let was = self.process.sums();
        self.process.spare(2);
        while let Err(rhizo_fs::Error::NoMemory) = self.process.on(&mut op) {
            let copies = self.process.look(|t| t.copies());
            let (counted, _) = copies.paid(u64::MAX);
            let others = self.process.on(|t| t.grant());
            self.process.lend(counted - copies.names);
            self.process.spare(2);
            let done = self.process.on(&mut op);
            self.process.on(|t| t.end_grant());
            let back = self.process.end_lend() + others;
            self.counted += counted as i64 - back as i64;
            if !matches!(done, Err(rhizo_fs::Error::NoMemory)) {
                break;
            }
        }
        let is = self.process.sums();
        let queues = |s: rhizo_fs::Sums| count::queues_of(s.sockets, s.pipes);
        let [was, is] = [was, is].map(|s| (s.charged + queues(s)) as i64);
        self.counted += is - was;
    }

    /// One change of many, as `what` says.
    fn change(&mut self, what: u8) {
        let how = rhizo_fs::OpenFlags {
            read: true,
            write: true,
            create: true,
            ..Default::default()
        };
        let name = [&b"/new"[..], b"/f", b"/d", b"/o"][usize::from(what >> 4) % 4];
        match what % 8 {
            0 => self.run(|t| t.open(None, name, how, 2)),
            1 => self.run(|t| t.unlink(None, name, false)),
            2 => self.run(|t| t.mkdir(None, name)),
            3 => self.run(|t| t.unlink(None, name, true)),
            4 => self.run(|t| t.pipe(true, false)),
            5 => self.run(|t| t.close(u32::from(what >> 3))),
            6 => self.run(|t| t.write(3, &[what; 300], Some(u64::from(what) << 6))),
            _ => self.run(|t| t.truncate(3, u64::from(what) << 6)),
        }
    }
}

/// A process of a crew whose files are `/f`, with two blocks, and another
/// that does `change` as the lock is free for the `at`th time.
fn beside(
    at: usize,
    mut change: impl FnMut(&mut Other) + 'static,
) -> (Machine<X86_64>, std::rc::Rc<std::cell::RefCell<Other>>) {
    let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
    m.becomes_a_crew();
    let process = m.process.as_mut().unwrap().fork(2).unwrap();
    let other = std::rc::Rc::new(std::cell::RefCell::new(Other {
        process,
        counted: 0,
    }));
    let (second, mut left) = (other.clone(), at);
    BETWEEN.set(Some(Box::new(move || {
        if left == 0 {
            change(&mut second.borrow_mut());
        }
        left = left.wrapping_sub(1);
    })));
    (m, other)
}

/// Another process cuts the file between any two pieces of a write to a
/// block it had: the write adds none that was not counted.
#[test]
fn a_write_adds_what_it_asked_for() {
    for at in 0..8 {
        let (mut m, other) = beside(at, |other| other.run(|t| t.truncate(3, 0)));
        m.frames.kernel = 1 << 20;
        m.frames.kernel_limit = m.frames.kernel;
        let (_, wrote) = m.call(18, [FILE_FD, DATA, 100, 0, 0, 0]); // pwrite64
        BETWEEN.set(None);
        let blocks = m.process.as_mut().unwrap().look(|t| t.blocks());
        assert!(
            blocks == 0 || (wrote, blocks) == (100, 2),
            "{at}: {wrote} with {blocks} blocks"
        );
        drop(other);
    }
}

/// Another process maps the file between any two pieces of a cut within a
/// block: the block is copied only if there was room for that.
#[test]
fn a_cut_copies_what_it_asked_for() {
    for at in 0..6 {
        let page = std::rc::Rc::new(std::cell::RefCell::new(None));
        let held = page.clone();
        let (mut m, other) = beside(at, move |other| {
            let (ino, _) = other.process.look(|t| t.file(3)).unwrap();
            *held.borrow_mut() = Some(other.process.look(|t| t.page(ino, 0)).unwrap());
        });
        m.services.room = 0;
        let before = m.process.as_mut().unwrap().copied();
        let (_, cut) = m.call(77, [FILE_FD, 100, 0, 0, 0, 0]); // ftruncate
        BETWEEN.set(None);
        let copied = m.process.as_mut().unwrap().copied() - before;
        assert!(
            copied == 0 && (cut == 0 || cut == -28),
            "{at}: {cut}, {copied} copied"
        );
        drop((page, other));
    }
}

/// The last close of a file of a volume that has no name frees its blocks,
/// after the hold.
#[test]
fn a_file_of_a_volume_goes_after_the_hold() {
    let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
    m.becomes_a_crew();
    let fs = m.process.as_mut().unwrap();
    let volume = fs.on(|t| {
        t.mkdir(None, b"/w").unwrap();
        t.share(b"/w", locked).unwrap()
    });
    let how = rhizo_fs::OpenFlags {
        write: true,
        create: true,
        ..Default::default()
    };
    let fd = fs.on(|t| t.open(None, b"/w/f", how, 1)).unwrap();
    fs.spare(1);
    fs.on(|t| t.write(fd, b"bytes", None)).unwrap();
    fs.on(|t| t.unlink(None, b"/w/f", false)).unwrap();
    fs.on(|t| t.close(fd)).unwrap();
    drop(volume);
}

/// A socket that another process binds first refuses the name made for it:
/// the name goes, and what was counted for it. Another file that a process
/// put there meanwhile stays.
#[test]
fn a_name_its_socket_refuses_goes() {
    for at in [0, 1, 2, 100] {
        let there = std::rc::Rc::new(std::cell::Cell::new(false));
        let put = there.clone();
        let (mut m, other) = beside(at, move |other| {
            let moved = |t: &mut rhizo_fs::Tables| t.rename(None, b"/n", None, b"/moved");
            let _ = other.process.on(moved);
            other.process.on(|t| t.mkdir(None, b"/n")).unwrap();
            put.set(true);
        });
        let h = m
            .net
            .socket(rhizo_net::Family::Unix, rhizo_net::Type::Stream);
        let h = h.unwrap();
        let name = m.net.new_name();
        let path = b"/first".to_vec();
        m.net
            .bind(h, &rhizo_net::Addr::Unix { name, path })
            .unwrap();
        m.frames.kernel = 1 << 20;
        let mut process = m.process.take().unwrap();
        let mut cx: Context<_, _, _, _, (_, _, _, _, _)> = Context {
            pt: PageTable::<X86_64>::from_root(m.cell.root),
            mem: &mut m.mem,
            tlb: &mut m.tlb,
            frames: &mut m.frames,
            services: &mut m.services,
            fs: &mut process,
            net: &mut m.net,
            deadline: None,
            pager: &mut m.pager,
            pages: &mut m.pages,
        };
        let refused = sockets::bind_path(&mut cx, h, b"/n");
        BETWEEN.set(None);
        assert_eq!(refused, Err(if at == 0 { -98 } else { -22 }), "{at}");
        let stays = process.look(|t| t.lstat(None, b"/n")).is_ok();
        assert_eq!(stays, there.get(), "{at}");
        assert!(there.get() || m.frames.kernel == 1 << 20, "{at}");
        drop(other);
    }
}

/// (AArch64 number, x86_64 number, arguments) of calls that read or write
/// user memory, with `p` as its pointer and `n` as its length.
fn pointer_calls(p: u64, n: u64) -> Vec<(u64, u64, [u64; 6])> {
    let cwd = AT_FDCWD;
    vec![
        (64, 1, [1, p, n, 0, 0, 0]),                 // write (console)
        (64, 1, [FILE_FD, p, n, 0, 0, 0]),           // write (file)
        (63, 0, [FILE_FD, p, n, 0, 0, 0]),           // read
        (67, 17, [FILE_FD, p, n, 0, 0, 0]),          // pread64
        (68, 18, [FILE_FD, p, n, 0, 0, 0]),          // pwrite64
        (66, 20, [1, p, 1, 0, 0, 0]),                // writev
        (160, 63, [p, 0, 0, 0, 0, 0]),               // uname
        (113, 228, [1, p, 0, 0, 0, 0]),              // clock_gettime
        (278, 318, [p, n, 0, 0, 0, 0]),              // getrandom
        (80, 5, [1, p, 0, 0, 0, 0]),                 // fstat
        (17, 79, [p, 4096, 0, 0, 0, 0]),             // getcwd
        (56, 257, [cwd, p, 0, 0, 0, 0]),             // openat
        (56, 257, [cwd, p, 0x42, 0, 0, 0]),          // openat (O_CREAT)
        (34, 258, [cwd, p, 0o755, 0, 0, 0]),         // mkdirat
        (35, 263, [cwd, p, 0, 0, 0, 0]),             // unlinkat
        (36, 266, [p, cwd, p, 0, 0, 0]),             // symlinkat
        (78, 267, [cwd, p, p, 64, 0, 0]),            // readlinkat
        (49, 80, [p, 0, 0, 0, 0, 0]),                // chdir
        (48, 269, [cwd, p, 0, 0, 0, 0]),             // faccessat
        (79, 262, [cwd, p, DATA, 0, 0, 0]),          // newfstatat (path)
        (79, 262, [FILE_FD, DATA, p, 0x1000, 0, 0]), // newfstatat (result)
        (38, 264, [cwd, p, cwd, DATA, 0, 0]),        // renameat
        (101, 35, [p, 0, 0, 0, 0, 0]),               // nanosleep
        (115, 230, [1, 0, p, 0, 0, 0]),              // clock_nanosleep
        (72, 270, [0, 0, 0, 0, p, 0]),               // pselect6
        (134, 13, [2, 0, p, 8, 0, 0]),               // rt_sigaction
        (135, 14, [0, 0, p, 8, 0, 0]),               // rt_sigprocmask
        (261, 302, [0, 3, 0, p, 0, 0]),              // prlimit64
        (163, 97, [3, p, 0, 0, 0, 0]),               // getrlimit
        (65, 19, [FILE_FD, p, 1, 0, 0, 0]),          // readv
        (61, 217, [DIR, p, 1024, 0, 0, 0]),          // getdents64
        (291, 332, [cwd, PATH, 0, 0x7ff, p, 0]),     // statx (result)
        (59, 293, [p, 0, 0, 0, 0, 0]),               // pipe2
        (73, 271, [p, 1, TIME, 0, 0, 0]),            // ppoll
        (21, 233, [EPOLL, 1, PAIR, p, 0, 0]),        // epoll_ctl
        (199, 53, [1, 1, 0, p, 0, 0]),               // socketpair
        (200, 49, [UDP, p, 16, 0, 0, 0]),            // bind
        (203, 42, [UDP, p, 16, 0, 0, 0]),            // connect
        (204, 51, [UDP, p, LEN, 0, 0, 0]),           // getsockname
        (208, 54, [TCP, 1, 2, p, 4, 0]),             // setsockopt
        (209, 55, [TCP, 1, 4, p, LEN, 0]),           // getsockopt
        (206, 44, [PAIR, p, n, 0, 0, 0]),            // sendto
        (211, 46, [PAIR, p, 0, 0, 0, 0]),            // sendmsg
        (212, 47, [PEER, p, 0x40, 0, 0, 0]),         // recvmsg
        (134, 13, [10, p, 0, 8, 0, 0]),              // rt_sigaction (new)
        (136, 127, [p, 8, 0, 0, 0, 0]),              // rt_sigpending
        (133, 130, [p, 8, 0, 0, 0, 0]),              // rt_sigsuspend
        (137, 128, [p, 0, TIME, 8, 0, 0]),           // rt_sigtimedwait
        (132, 131, [p, 0, 0, 0, 0, 0]),              // sigaltstack
        (435, 435, [p, 88, 0, 0, 0, 0]),             // clone3
        (123, 204, [0, 128, p, 0, 0, 0]),            // sched_getaffinity
    ]
}

// x86_64 call numbers.
const X_MMAP: u64 = 9;
const X_BRK: u64 = 12;
const X_MPROTECT: u64 = 10;
const X_MUNMAP: u64 = 11;
const X_ARCH_PRCTL: u64 = 158;

#[test]
fn mprotect_cannot_open_kernel_pages_to_a_cell() {
    let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
    let kernel = m.kernel_memory();
    for (addr, len) in [
        (KERNEL_DATA, FRAME_SIZE),
        (KERNEL_LARGE, LARGE_PAGE_SIZE),
        (KERNEL_TEXT, FRAME_SIZE),
        (DATA, KERNEL_DATA - DATA + FRAME_SIZE),
    ] {
        for prot in [1, 3, 5] {
            let (_, r) = m.call(X_MPROTECT, [addr, len, prot, 0, 0, 0]);
            assert!(r < 0, "mprotect({addr:#x}, {len:#x}, {prot}) = {r}");
        }
    }
    assert!(m.kernel_memory() == kernel, "kernel pages unchanged");
    m.end();
}

#[test]
fn munmap_cannot_remove_kernel_pages() {
    let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
    let kernel = m.kernel_memory();
    for (addr, len) in [
        (KERNEL_DATA, FRAME_SIZE),
        (0, u64::MAX),
        (DATA, u64::MAX - DATA),
    ] {
        assert_eq!(m.call(X_MUNMAP, [addr, len, 0, 0, 0, 0]).1, -EINVAL);
    }
    assert!(m.kernel_memory() == kernel, "kernel pages unchanged");
    m.end();
}

/// No mapping of the cell reaches the range the kernel keeps for model
/// state (design D10 of `add-accelerators`): a fixed one there is refused,
/// and the others end below it.
#[test]
fn mmap_never_reaches_the_kv_range() {
    use rhizo_cell::{KV_BASE, KV_END};
    let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
    let (anon, fixed) = (0x22, 0x32); // MAP_PRIVATE | MAP_ANONYMOUS (| MAP_FIXED)
    for (at, len) in [
        (KV_BASE, 0x1000),
        (KV_BASE - 0x1000, 0x2000),
        (KV_END - 0x1000, 0x1000),
        (0x1000, USER_END - 0x1000),
    ] {
        assert_eq!(m.call(X_MMAP, [at, len, 3, fixed, u64::MAX, 0]).1, -EINVAL);
    }
    let room = KV_BASE - MMAP_BASE;
    assert_eq!(
        m.call(X_MMAP, [0, room + 0x1000, 0, anon, u64::MAX, 0]).1,
        -ENOMEM
    );
    let at = m.call(X_MMAP, [KV_END, 0x1000, 3, fixed, u64::MAX, 0]).1;
    assert_eq!(at as u64, KV_END, "fixed above the range");
    let at = m.call(X_MMAP, [0, 0x1000, 3, anon, u64::MAX, 0]).1 as u64;
    assert!(at + 0x1000 <= KV_BASE, "{at:#x}");
    m.end();
}

/// No call maps anything below the lowest address of a cell: a fixed
/// mapping there is refused whatever it maps, and one just above is not.
#[test]
fn nothing_maps_the_lowest_addresses() {
    const EPERM: i64 = 1;
    let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
    let (anon, file, none) = (0x32, 0x12, u64::MAX); // MAP_PRIVATE | MAP_FIXED
    for at in [0, 0x1000, USER_START - 0x1000] {
        for len in [0x1000, 0x2_0000] {
            for prot in [0, 3, 5, 7] {
                let r = m.call(X_MMAP, [at, len, prot, anon, none, 0]).1;
                assert_eq!(r, -EPERM, "{at:#x} {len:#x} {prot}");
            }
            let r = m.call(X_MMAP, [at, len, 1, file, FILE_FD, 0]).1;
            assert_eq!(r, -EPERM, "{at:#x} {len:#x} a file");
        }
        for prot in [0, 3, 7] {
            m.call(X_MPROTECT, [at, 0x1000, prot, 0, 0, 0]);
        }
        assert!(m.pt_translate(at).is_none(), "{at:#x}");
    }
    let r = m.call(X_MMAP, [USER_START, 0x1000, 3, anon, none, 0]).1;
    assert_eq!(r as u64, USER_START);
    m.end();
}

/// The extreme heap and mapping cursors a snapshot may bring (`BadState`
/// refuses any other) let no call map past them: not in the range the
/// kernel keeps for model state, nor over the stack.
#[test]
fn the_last_cursors_a_snapshot_may_have_map_nothing() {
    use rhizo_cell::{KV_BASE, KV_END};
    let anon = 0x22; // MAP_PRIVATE | MAP_ANONYMOUS
    let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
    m.cell.mmap_next = KV_BASE;
    assert_eq!(m.call(X_MMAP, [0, 0x1000, 3, anon, u64::MAX, 0]).1, -ENOMEM);
    for at in [KV_BASE, KV_END - 0x1000, KV_END, USER_END - (8 << 20)] {
        for prot in [1, 3, 7] {
            let r = m.call(X_MPROTECT, [at, 0x1000, prot, 0, 0, 0]).1;
            assert_eq!(r, -ENOMEM, "{at:#x} {prot}");
        }
        assert!(m.pt_translate(at).is_none(), "{at:#x}");
    }
    for heap in [MMAP_BASE, KV_BASE, USER_END] {
        (m.cell.brk_start, m.cell.brk) = (heap, heap);
        for want in [0, heap - 0x1000, heap + 0x1000, u64::MAX] {
            assert_eq!(m.call(X_BRK, [want, 0, 0, 0, 0, 0]).1 as u64, heap);
        }
        assert!(m.pt_translate(heap).is_none(), "{heap:#x}");
    }
    m.end();
}

/// The kernel runs a call to its end with no preemption: a range of the
/// whole user half, nearly all of it empty, must not take a step per page
/// (2^35 steps would stop every cell for hours).
#[test]
fn huge_empty_ranges_take_few_steps() {
    let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
    let start = std::time::Instant::now();
    assert_eq!(m.call(X_MPROTECT, [0, USER_END, 1, 0, 0, 0]).1, -ENOMEM);
    assert_eq!(
        m.call(X_MPROTECT, [DATA, USER_END - DATA, 1, 0, 0, 0]).1,
        -ENOMEM
    );
    assert_eq!(
        m.call(X_MUNMAP, [MMAP_BASE, USER_END - MMAP_BASE, 0, 0, 0, 0])
            .1,
        0
    );
    assert_eq!(m.call(X_MUNMAP, [0, USER_END, 0, 0, 0, 0]).1, 0);
    assert!(m.pt_translate(DATA).is_none(), "everything unmapped");
    // Writable and executable over terabytes: refused, or a range at once.
    assert_eq!(m.call(X_MPROTECT, [0, USER_END, 7, 0, 0, 0]).1, -ENOMEM);
    let anon = 0x22; // MAP_PRIVATE | MAP_ANONYMOUS
    let huge = 1 << 45;
    let at = m.call(X_MMAP, [0, huge, 0, anon, u64::MAX, 0]).1 as u64;
    assert_eq!(m.call(X_MPROTECT, [at, huge, 7, 0, 0, 0]).1, 0);
    assert_eq!(m.call(X_MUNMAP, [at, huge, 0, 0, 0, 0]).1, 0);
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    m.end();
}

#[test]
fn the_thread_pointer_stays_in_the_cell() {
    const ARCH_SET_FS: u64 = 0x1002;
    const EPERM: i64 = 1;
    let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
    for bad in [
        0x0000_8000_0000_0000,
        0x8000_0000_0000_0000,
        KERNEL_DATA,
        u64::MAX,
    ] {
        assert_eq!(
            m.call(X_ARCH_PRCTL, [ARCH_SET_FS, bad, 0, 0, 0, 0]).1,
            -EPERM
        );
    }
    assert_eq!(m.cell.regs().tls, 0, "unchanged");
    assert_eq!(m.call(X_ARCH_PRCTL, [ARCH_SET_FS, DATA, 0, 0, 0, 0]).1, 0);
    assert_eq!(m.cell.regs().tls, DATA);
    m.end();
}

#[test]
fn unknown_calls_are_reported_once_whatever_their_number() {
    let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
    for nr in [5000, 5000, u64::MAX, u64::MAX, 1 << 40, 1023, 1023] {
        assert_eq!(m.call(nr, [0; 6]).1, -ENOSYS);
    }
    assert!(m.services.logged <= 4, "{} messages", m.services.logged);
    m.end();
}

/// A file system holding something of every kind the encoding knows:
/// directories, a file with a hole and a partial last block, a second name
/// for it, a pipe holding bytes, an event counter, an `epoll` instance
/// watching them, a Unix socket name, a link, a directory another cell made
/// one in, and a working directory below the root.
fn rich_fs() -> rhizo_fs::Fs {
    use rhizo_fs::{EpollOp, OpenFlags};
    let mut fs = rhizo_fs::Fs::new();
    fs.mkdir(None, b"/d").unwrap();
    fs.mkdir(None, b"/d/e").unwrap();
    fs.put_file(b"/d/f", &[7; 5000]).unwrap();
    let rw = OpenFlags {
        read: true,
        write: true,
        ..OpenFlags::default()
    };
    let f = fs.open(None, b"/d/f", rw, 2).unwrap();
    fs.write(f, b"far", Some(5 * 4096)).unwrap();
    let (r, w) = fs.pipe(false, false).unwrap();
    fs.write_pipe(w, b"queued").unwrap();
    let ev = fs.eventfd(3, false, true, false).unwrap();
    let ep = fs.epoll_create(false).unwrap();
    fs.epoll_ctl(ep, EpollOp::Add, r, 1, 9).unwrap();
    fs.epoll_ctl(ep, EpollOp::Add, ev, 1, 10).unwrap();
    fs.bind_name(None, b"/d/sock", 77).unwrap();
    fs.dup(f, 20, true, true).unwrap();
    fs.symlink(b"../d/f", None, b"/d/l").unwrap();
    fs.mkdir(None, b"/w").unwrap();
    let volume = fs.share(b"/w", locked).unwrap();
    let mut other = rhizo_fs::Fs::new();
    other.mount_live(b"/v", &volume, true).unwrap();
    other.symlink(b"/d/f", None, b"/v/l").unwrap();
    fs.chdir(b"/d/e").unwrap();
    fs
}

struct Locked(std::sync::Mutex<rhizo_fs::Tables>);

impl rhizo_fs::Lock for Locked {
    fn with(&self, f: &mut dyn FnMut(&mut rhizo_fs::Tables)) {
        f(&mut self.0.try_lock().expect("never locked twice"));
    }
}

fn locked(tree: rhizo_fs::Tables) -> Box<dyn rhizo_fs::Lock> {
    Box::new(Locked(tree.into()))
}

/// The files of a cell resumed from `bytes`, unless they are refused.
fn resumed(bytes: &[u8]) -> Option<rhizo_fs::Fs> {
    let mut fs = rhizo_fs::Fs::decode(bytes).ok()?;
    fs.forget_detached(locked);
    Some(fs)
}

/// Calls on descriptors and paths: any of them, with descriptors and
/// small values most of the time.
fn file_calls(arch: Arch) -> impl Strategy<Value = Vec<Call>> {
    // x86_64: read, write, close, fstat, poll, lseek, mmap, pread64,
    // pwrite64, readv, writev, pipe, dup, dup2, fcntl, ftruncate,
    // getdents64, getcwd, chdir, epoll_wait, epoll_ctl, openat, mkdirat,
    // unlinkat, renameat, eventfd2, newfstatat, ioctl, connect, bind,
    // symlinkat, readlinkat.
    let nr = [
        0u64, 1, 3, 5, 7, 8, 9, 17, 18, 19, 20, 22, 32, 33, 72, 77, 217, 79, 80, 232, 233, 257,
        258, 263, 264, 290, 262, 16, 42, 49, 266, 267,
    ];
    let nr = nr.into_iter().filter_map(|nr| same_call(nr, arch));
    let nr = prop::sample::select(nr.collect::<Vec<_>>());
    let small = || prop_oneof![4 => (0u64..24).boxed(), 1 => arg().boxed()].boxed();
    prop::collection::vec(
        (
            nr,
            [
                small(),
                arg().boxed(),
                small(),
                small(),
                small(),
                arg().boxed(),
            ],
        ),
        1..30,
    )
}

/// Where `bytes` hold structure: outside long runs of one byte, which are
/// file contents and nearly all of an encoded file system.
fn structure(bytes: &[u8]) -> Vec<usize> {
    let (mut at, mut out) = (0, Vec::new());
    for run in bytes.chunk_by(|a, b| a == b) {
        if run.len() < 200 {
            out.extend(at..at + run.len());
        }
        at += run.len();
    }
    out
}

/// `bytes` with `edits` (a place in its [`structure`], new byte) made and
/// cut to `keep` bytes when given.
fn mutated(mut bytes: Vec<u8>, edits: &[(usize, u8)], keep: Option<usize>) -> Vec<u8> {
    let places = structure(&bytes);
    for &(at, b) in edits {
        bytes[places[at % places.len()]] = b;
    }
    if let Some(k) = keep {
        bytes.truncate(k % (bytes.len() + 1));
    }
    bytes
}

proptest! {
    /// A file system decoded from tampered bytes (as a snapshot from
    /// outside holds them) is refused or works: no call on it panics, and
    /// the kernel survives as with any cell.
    #[test]
    fn decoded_files_cannot_hurt_the_kernel(
        edits in prop::collection::vec((any::<usize>(), any::<u8>()), 0..4),
        keep in prop::option::weighted(0.1, any::<usize>()),
        calls in file_calls(Arch::X86_64),
    ) {
        let mut bytes = Vec::new();
        rich_fs().encode(&mut bytes);
        let bytes = mutated(bytes, &edits, keep);
        if let Some(fs) = resumed(&bytes) {
            let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
            m.fs = fs;
            m.fill(&[]);
            survive_in(m, &calls);
        }
    }

    /// Random bytes never decode into a file system that breaks: alone
    /// (hardly ever accepted), or over a stretch of an encoded one.
    #[test]
    fn random_bytes_are_refused_or_work(
        alone in prop::collection::vec(any::<u8>(), 0..256),
        at in any::<usize>(),
        noise in prop::collection::vec(any::<u8>(), 1..16),
        calls in file_calls(Arch::Aarch64),
    ) {
        let mut bytes = Vec::new();
        rich_fs().encode(&mut bytes);
        let at = structure(&bytes)[at % structure(&bytes).len()];
        for (b, n) in bytes[at..].iter_mut().zip(noise) {
            *b = n;
        }
        for bytes in [alone, bytes] {
            if let Some(fs) = resumed(&bytes) {
                let mut m = Machine::<Aarch64>::new(Arch::Aarch64, false);
                m.fs = fs;
                m.fill(&[]);
                survive_in(m, &calls);
            }
        }
    }
}

/// Every [`SOUND`] call does its work or waits in a fresh cell, or it would
/// spend the fuzzers' cases on the first check of its arguments.
#[test]
fn sound_calls_get_past_their_checks() {
    for arch in [Arch::X86_64, Arch::Aarch64] {
        for &(x86, args) in SOUND {
            let Some(nr) = same_call(x86, arch) else {
                continue;
            };
            let mut m = Machine::<X86_64>::new(arch, true);
            m.fill(&[]);
            m.open_every_kind();
            let (outcome, result) = m.call(nr, args);
            assert!(
                outcome != Outcome::Resume || result >= 0,
                "{arch:?} {x86} {args:x?}: {result}"
            );
        }
    }
}

/// Finding S16: buffers whose lengths add up past 2^64 (each one at most
/// `SSIZE_MAX`, as Linux allows) made `sendmsg` and `recvmsg` overflow,
/// which panics a kernel built with overflow checks.
#[test]
fn buffer_lengths_that_overflow_their_sum_are_harmless() {
    const X_SENDMSG: u64 = 46;
    const X_RECVMSG: u64 = 47;
    const X_SOCKETPAIR: u64 = 53;
    let mut m = Machine::<X86_64>::new(Arch::X86_64, true);
    assert_eq!(m.call(X_SOCKETPAIR, [1, 1, 0, DATA, 0, 0]).1, 0);
    let mut fds = [0u8; 8];
    let pt = PageTable::<X86_64>::from_root(m.cell.root);
    memory::copy_from(&pt, &m.mem, DATA, &mut fds).unwrap();
    let (a, b) = (
        u64::from(u32::from_le_bytes(fds[..4].try_into().unwrap())),
        u64::from(u32::from_le_bytes(fds[4..].try_into().unwrap())),
    );
    // Three buffers of SSIZE_MAX bytes each, all at the cell's page, and a
    // `msghdr` pointing at them.
    let (iov, msg) = (DATA + 64, DATA + 256);
    let mut list = Vec::new();
    for _ in 0..3 {
        list.extend_from_slice(&(DATA + 1024).to_le_bytes());
        list.extend_from_slice(&(i64::MAX as u64).to_le_bytes());
    }
    let mut hdr = [0u8; 56];
    hdr[16..24].copy_from_slice(&iov.to_le_bytes());
    hdr[24..32].copy_from_slice(&3u64.to_le_bytes());
    memory::copy_to(&pt, &mut m.mem, iov, &list).unwrap();
    memory::copy_to(&pt, &mut m.mem, msg, &hdr).unwrap();
    let (_, sent) = m.call(X_SENDMSG, [a, msg, 0, 0, 0, 0]);
    assert!(sent == -EFAULT || sent > 0, "sendmsg: {sent}");
    let (_, got) = m.call(X_RECVMSG, [b, msg, 0x40, 0, 0, 0]);
    assert!(
        got == -EAGAIN || got == -EFAULT || got >= 0,
        "recvmsg: {got}"
    );
    m.end();
}

/// A pager that keeps write-or-execute ranges and brings in the pages it was
/// given.
#[derive(Default)]
struct Ranges {
    wx: WxRanges,
    /// Pages it brings in, each with its frame.
    missing: Vec<(u64, u64)>,
}

impl<F: EntryFormat> Pager<F, FakePhysicalMemory> for Ranges {
    fn page_in(
        &mut self,
        pt: &PageTable<F>,
        mem: &mut FakePhysicalMemory,
        addr: u64,
        _: bool,
    ) -> Paged {
        assert!(!LOCKED.get(), "a page brought in under a lock");
        let page = addr & !(FRAME_SIZE - 1);
        let Some(i) = self.missing.iter().position(|m| m.0 == page) else {
            return Paged::Nothing;
        };
        let (_, phys) = self.missing.swap_remove(i);
        let flags = PageFlags::USER | PageFlags::NO_EXECUTE | PageFlags::WRITABLE;
        pt.map(mem, &mut || None, page, phys, PageSize::Small, flags)
            .unwrap();
        Paged::Done
    }

    fn wx(&mut self) -> Option<&mut WxRanges> {
        Some(&mut self.wx)
    }
}
