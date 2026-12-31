//! What the system calls of a cell ask of the kernel (`rhizo_abi::Services`):
//! console, clocks, memory, FP state and random bytes.

use super::*;

/// In-kernel tests: how long a call goes on before it gives the CPU back,
/// which on a fast machine no call of a test takes.
#[cfg(feature = "ktest")]
pub static CALL_TURN_NS: AtomicU64 = AtomicU64::new(rhizo_sched::SLICE_NS);

/// Most output kept for one cell when the host captures it (spec
/// `isolation`): a cell printing without end cannot fill the kernel heap.
const CAPTURE_MAX: usize = 1 << 20;
/// Output of one cell that may take more of the kernel's reserve than the
/// rest: a cell that prints little is heard beside cells that print much.
const CAPTURE_SMALL: usize = 4 << 10;

/// What a cell printed that nobody took yet.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Captured {
    pub bytes: Vec<u8>,
    /// How many more it printed that were not kept (change
    /// `say-lost-output`).
    pub lost: u64,
}

/// How long a print waits for what other cells were promised for theirs
/// and have not taken yet: the time of one copy of a capture's half (some
/// 80 us), and room for a slow one. Past it the host stopped the other CPU.
const PROMISES_NS: u64 = 200_000;
/// In-kernel tests: that time, and how many waits there were.
#[cfg(feature = "ktest")]
pub static PROMISES: [AtomicU64; 2] = [AtomicU64::new(PROMISES_NS), AtomicU64::new(0)];

/// Makes room for `n` more bytes in `capture`, if the kernel has memory to
/// spare for it. With `wait`, shortages that pass are waited for: blocks
/// under a balloon report, as for a cell's frames, and memory promised to
/// other captures (change `wait-for-promised-room`). `wait` only outside the
/// sockets' lock and the scheduler's.
#[cold]
fn grow(capture: &mut Vec<u8>, n: usize, wait: bool) -> bool {
    let size = (capture.len() + n).max(2 * capture.capacity());
    let parts = if size <= CAPTURE_SMALL { 4 } else { 2 };
    let spare = || memory::spare(size as u64, parts).then_some(());
    let after = || {
        #[cfg(feature = "ktest")]
        let limit = {
            assert!(!NET.is_held_here(), "a wait with the sockets held");
            assert!(!sched::is_held_here(), "a wait with the scheduler held");
            PROMISES[1].fetch_add(1, Ordering::Relaxed);
            PROMISES[0].load(Ordering::Relaxed)
        };
        #[cfg(not(feature = "ktest"))]
        let limit = PROMISES_NS;
        memory::after_report(spare).or_else(|| memory::after_promises(size as u64, parts, limit))
    };
    if spare().or_else(|| wait.then(after)?).is_none() {
        return false;
    }
    let grown = capture.try_reserve(n).is_ok();
    memory::spared(size as u64);
    grown
}

/// Room in `capture` for `bytes` more, as much of it as is kept of one cell,
/// or for a half, a quarter... of that: the call waits once, whatever it
/// prints, before it can hold the sockets.
#[cold]
#[inline(never)]
fn grow_ahead(capture: &mut Vec<u8>, bytes: u64) {
    let most = CAPTURE_MAX.saturating_sub(capture.len());
    let mut n = usize::try_from(bytes).unwrap_or(most).min(most);
    let mut wait = true;
    while n > capture.capacity() - capture.len() && !grow(capture, n, wait) {
        wait = false;
        n /= 2;
    }
}

/// What is captured of `bytes` that a cell prints now, for the in-kernel
/// tests.
#[cfg(feature = "ktest")]
pub fn captured(bytes: &[u8]) -> Vec<u8> {
    let mut capture = Captured::default();
    KernelServices {
        capture: Some(&mut capture),
        echo: false,
        rare: &mut Rare::default(),
        fp_in_cpu: false,
        waited: false,
    }
    .write_bytes(bytes);
    capture.bytes
}

/// For the in-kernel tests: a call that says it prints `expected` bytes,
/// prints `bytes` and ends, the last two when `then` is told to, with
/// `room` in the capture beforehand. What room it had when `then` began and
/// has at its end, and what was captured.
#[cfg(feature = "ktest")]
pub fn print_said(
    room: usize,
    expected: u64,
    bytes: &[u8],
    then: impl FnOnce(&mut dyn FnMut()),
) -> (usize, usize, usize) {
    let mut capture = Captured {
        bytes: Vec::with_capacity(room),
        ..Captured::default()
    };
    let mut services = KernelServices {
        capture: Some(&mut capture),
        echo: false,
        rare: &mut Rare::default(),
        fp_in_cpu: false,
        waited: false,
    };
    services.expect_output(expected);
    let made = services.capture.as_ref().map_or(0, |c| c.bytes.capacity());
    then(&mut || {
        services.write_bytes(bytes);
        services.less_output();
    });
    (made, capture.bytes.capacity(), capture.bytes.len())
}

/// What the Unix epoch's clock shows at the kernel's zero of time, in
/// nanoseconds.
static EPOCH_NS: AtomicU64 = AtomicU64::new(0);

/// Takes the time the VMM's command line gave (`time=`), if it gave one, as
/// that of now. After [`init`](super::init): the first reading of the clock
/// finds its rate for good, for which some machines need the timer set up.
pub fn set_time(ms: Option<u64>) {
    let booted = timer::cycles_to_ns(Counter.cycles()).unwrap_or(0);
    let now = ms.map_or(booted, |ms| ms * 1_000_000);
    EPOCH_NS.store(now.saturating_sub(booted), Ordering::Relaxed);
}

/// Console output of a cell: echoed to the console and/or copied into
/// `capture`.
pub(super) struct KernelServices<'a> {
    pub(super) capture: Option<&'a mut Captured>,
    pub(super) echo: bool,
    pub(super) rare: &'a mut Rare,
    /// The calling thread's FP/SIMD state is in the CPU's registers.
    pub(super) fp_in_cpu: bool,
    /// The call said what it prints, and waited for room if it had to: it
    /// waits no more, and may hold the sockets now.
    pub(super) waited: bool,
}

/// Keeps what there is room for of `bytes` in `captured`, and counts the rest.
/// It waits for memory once, unless it `waited` already.
#[inline(always)]
fn print(captured: &mut Captured, bytes: &[u8], waited: &mut bool) {
    let Captured {
        bytes: capture,
        lost,
    } = captured;
    let mut n = bytes.len().min(CAPTURE_MAX.saturating_sub(capture.len()));
    if n <= capture.capacity() - capture.len()
        || grow(capture, n, !core::mem::replace(waited, true))
    {
        capture.extend_from_slice(&bytes[..n]);
    } else {
        n = 0;
    }
    *lost += (bytes.len() - n) as u64;
}

impl Console for KernelServices<'_> {
    fn write_bytes(&mut self, bytes: &[u8]) {
        if self.echo {
            BootConsole.write_bytes(bytes);
        }
        // Captured output is kernel heap no meter counts: bounded per cell,
        // grown only while the kernel has memory to spare, and never by an
        // allocation that could fail (and panic); the rest is counted.
        if let Some(capture) = self.capture.as_deref_mut() {
            print(capture, bytes, &mut self.waited);
        } else if let Some(crew) = &self.rare.crew {
            crew.on_output(|out| print(out, bytes, &mut true));
        }
    }
}

impl Services for KernelServices<'_> {
    fn log(&mut self, message: core::fmt::Arguments<'_>) {
        use core::fmt::Write;
        let _ = writeln!(rhizo_hal::ConsoleWriter(&mut BootConsole), "{message}");
    }

    fn monotonic_ns(&mut self) -> u64 {
        timer::cycles_to_ns(Counter.cycles()).unwrap_or(0)
    }

    fn realtime_ns(&mut self) -> u64 {
        EPOCH_NS.load(Ordering::Relaxed) + self.monotonic_ns()
    }

    fn can_store(&mut self, bytes: u64, holds: u64) -> bool {
        cell_may_hold(bytes, holds)
    }

    fn set_aside(&mut self, bytes: u64, own: u64, kept: u64, holds: u64) -> bool {
        set_aside(bytes, own, kept, holds)
    }

    fn own_counted(&mut self, frames: u64) {
        memory::own_counted(frames);
    }

    fn release(&mut self) {
        memory::release_aside();
    }

    fn make_room(&mut self) {
        closing_gives_way(0);
    }

    #[inline(always)]
    fn expect_output(&mut self, bytes: u64) {
        // With room enough too: only here does a call wait.
        if !core::mem::replace(&mut self.waited, true)
            && let Some(Captured { bytes: capture, .. }) = self.capture.as_deref_mut()
            && bytes > (capture.capacity() - capture.len()) as u64
        {
            grow_ahead(capture, bytes);
        }
    }

    /// Room past what growing piece by piece could have left goes back, by a
    /// copy that asks for its memory as a growth does: refused, the room
    /// stays.
    #[cold]
    fn less_output(&mut self) {
        let Some(Captured { bytes: capture, .. }) = self.capture.as_deref_mut() else {
            return;
        };
        if capture.capacity() > CAPTURE_SMALL.max(2 * capture.len()) {
            let mut less = Vec::new();
            if grow(&mut less, capture.len(), false) {
                less.extend_from_slice(capture);
                *capture = less;
            }
        }
    }

    /// The frames cells may have, fixed at boot: nothing another cell does
    /// changes it (design D1 of `close-cross-cell-leaks`).
    fn memory(&mut self) -> u64 {
        memory::with_frames(|f| f.usable_frames() as u64).unwrap_or(0) * FRAME_SIZE
    }

    fn save_fp(&mut self, fp: &mut FpState) {
        if self.fp_in_cpu {
            user::fp_save(fp);
        }
    }

    /// The CPU's registers no longer hold the thread's state: they are
    /// loaded from it before its code runs again.
    fn fp_replaced(&mut self) {
        if core::mem::take(&mut self.fp_in_cpu) {
            set_fp_owner(FP_STALE);
        }
    }

    fn makes_processes(&mut self) -> bool {
        self.rare.crew.is_some()
    }

    #[inline(always)]
    fn party(&mut self, cell: u32) -> u32 {
        match &self.rare.crew {
            None => cell,
            Some(crew) => crew.lead(),
        }
    }

    fn parent(&mut self, cell: u32) -> u32 {
        let crew = self.rare.crew.as_ref();
        crew.map_or(0, |crew| crew.parent_of(cell))
    }

    fn fork(&mut self, cell: u32, tid: u32, fork: rhizo_abi::Fork) -> bool {
        (self.rare.crew.as_ref()).is_some_and(|crew| procs::ask(crew, cell, tid, fork))
    }

    fn return_page(&mut self) -> Option<u64> {
        signals::return_page()
    }

    fn disk_wanted(&mut self, files: &rhizo_fs::Tables) {
        volumes::send(now_ns(), Some(files));
    }

    fn wanted(&mut self, cell: u32) -> bool {
        let taken = taken(crate::arch::cpu::index());
        #[cfg(not(feature = "ktest"))]
        let turn = rhizo_sched::SLICE_NS;
        #[cfg(feature = "ktest")]
        let turn = CALL_TURN_NS.load(Ordering::Relaxed);
        claimed(cell) || now_ns().saturating_sub(taken) >= turn
    }

    fn random(&mut self, out: &mut [u8]) {
        // Split off the kernel's on first use.
        self.rare
            .random
            .get_or_insert_with(|| RANDOM.with(Batched::split))
            .fill(out);
    }

    /// The one place egress refusals reach the audit log (design D7 and
    /// D18 of `add-cell-hierarchy`), with their destination, as
    /// `tcp 1.2.3.4:443`.
    fn egress_denied(&mut self, cell: u32, proto: rhizo_net::Proto, ip: [u8; 4], port: u16) {
        let proto = match proto {
            rhizo_net::Proto::Tcp => "tcp",
            rhizo_net::Proto::Udp => "udp",
            rhizo_net::Proto::Any => "any",
        };
        let detail = alloc::format!("{proto} {}.{}.{}.{}:{port}", ip[0], ip[1], ip[2], ip[3]);
        // The domain is filled in by the control kernel (0); repeats are
        // folded per cell, kind and second (spec `networking`, "Denial
        // storm").
        crate::audit::caused(
            rhizo_control::audit::Kind::Egress,
            cell,
            0,
            detail.as_bytes(),
        );
    }
}

/// The 16 random bytes of a new cell's stack (`AT_RANDOM`), from the
/// kernel's generator.
pub(super) fn start_random() -> [u8; 16] {
    let mut random = [0u8; 16];
    RANDOM.with(|g| g.fill(&mut random));
    random
}

/// The TLB of a hierarchy no CPU has used yet: nothing to flush (its tag's
/// old translations go on its first entry on each CPU).
pub(super) struct NewSpace;

impl Tlb for NewSpace {
    fn flush_page(&mut self, _: u64) {}
}
