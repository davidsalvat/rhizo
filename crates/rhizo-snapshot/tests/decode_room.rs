//! What reading a snapshot takes in memory, measured, against what
//! [`Snapshot::decode_room`] says: the kernel refuses a file by that
//! number, and an allocation it has no room for ends it. The files section
//! is measured in `rhizo-fs`. And what restoring or saving signal state
//! does without memory for it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell as Held;

use rhizo_cap::limits::{CHANNELS_MAX, HANDLES_MAX, MODULE_ENTRIES_MAX, QUEUE_MESSAGES_MAX};
use rhizo_cap::modules::{Approver, Budget, Caps, Entry, Policy};
use rhizo_cap::{Label, Rights};
use rhizo_cell::elf::Machine;
use rhizo_cell::signals::{Info, Notice, SIGRTMIN, SIGTERM, Signals};
use rhizo_cell::space::WxRanges;
use rhizo_cell::testing::CountingFrames;
use rhizo_cell::threads::Wait;
use rhizo_cell::{Cell, space};
use rhizo_fs::{FD_MAX, Fs};
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::cow::Frames;
use rhizo_mm::paging::{Aarch64, PageFlags, PageTable};
use rhizo_net::{Family, Options, Park, Record, Saved, Type};
use rhizo_snapshot::{
    FormatError, Handle, HandleKind, Handles, PREVIOUS, Session, Snapshot, VERSION, crc32c,
};

/// Counts the bytes this thread holds, and the most it held.
struct Counting;

thread_local! {
    static HELD: Held<(i64, i64)> = const { Held::new((0, 0)) };
    /// Allocations of this thread from the first size to before the second
    /// fail.
    static REFUSED: Held<(usize, usize)> = const { Held::new((0, 0)) };
}

fn count(bytes: i64) {
    _ = HELD.try_with(|h| {
        let now = h.get().0 + bytes;
        h.set((now, h.get().1.max(now)));
    });
}

// SAFETY: every call goes to the system allocator unchanged, or fails as
// the contract allows; counting allocates nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let (from, to) = REFUSED.try_with(Held::get).unwrap_or((0, 0));
        if (from..to).contains(&layout.size()) {
            return std::ptr::null_mut();
        }
        count(layout.size() as i64);
        // SAFETY: the caller's contract is the system allocator's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count(-(layout.size() as i64));
        // SAFETY: `ptr` came from `alloc` above, with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static HEAP: Counting = Counting;

/// Reads `bytes`, checks that it took no more than
/// [`Snapshot::decode_room`] says, and gives what it read.
#[track_caller]
fn fits(what: &str, bytes: Vec<u8>) -> Result<Snapshot, FormatError> {
    let start = HELD.get().0;
    HELD.set((start, start));
    let (len, room) = (bytes.len(), Snapshot::decode_room(&bytes));
    assert_eq!(HELD.get(), (start, start), "the walk allocates nothing");
    let read = Snapshot::from_bytes(bytes, Machine::Aarch64, crc32c);
    let took = (HELD.get().1 - start) as u64;
    assert!(
        took <= room,
        "{what}: {took} bytes for {len} encoded, {room} counted"
    );
    read
}

/// A snapshot of a cell with a page, `files`, `sockets` and `handles`.
fn snapshot(files: &Fs, sockets: &[Record], handles: &Handles) -> (Snapshot, FakePhysicalMemory) {
    snapshot_of(files, sockets, handles, None)
}

/// [`snapshot`] of a cell with signal state `signals`.
fn snapshot_of(
    files: &Fs,
    sockets: &[Record],
    handles: &Handles,
    signals: Option<Box<Signals>>,
) -> (Snapshot, FakePhysicalMemory) {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(64));
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let mut tlb = RecordingTlb::default();
    space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, 0x60_0000, 0x1000, rw).unwrap();
    let mut cell = Cell::new(3, pt.root(), 0x40_0000, 0x7fff_0000, 0x61_0000);
    cell.signals = signals;
    let snapshot = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &cell,
        &[],
        &WxRanges::default(),
        files,
        sockets,
        handles,
        0,
        &mut mem,
        &mut frames,
        |_, _| unreachable!("nothing shared"),
        false,
    );
    (snapshot, mem)
}

/// The export of a cell with nothing open, its sockets section (0), its
/// handles section (1) or its signals section (2) replaced by `section`,
/// as a hostile file of `version` has it: the previous one has no signals
/// section.
fn forged(version: u32, which: usize, section: &[u8]) -> Vec<u8> {
    let (snapshot, mem) = snapshot(&Fs::new(), &[], &Handles::default());
    let bytes = snapshot.export(&mem, crc32c);
    let files = snapshot.files_bytes();
    let at = bytes.windows(files.len()).position(|w| w == files).unwrap();
    let mut at = at + files.len();
    let len = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize;
    let signals = (0..2).fold(at, |at, _| at + 8 + len(at));
    let after = bytes.len() - 4 - signals;
    for _ in 0..which {
        at += 8 + len(at);
    }
    let rest = &bytes[at + 8 + len(at)..bytes.len() - 4];
    let size = (section.len() as u64).to_le_bytes();
    let mut forged = [&bytes[..at], &size, section, rest].concat();
    if version == PREVIOUS {
        let at = forged.len() - after;
        forged.drain(at..at + 8);
    }
    forged[8..12].copy_from_slice(&version.to_le_bytes());
    let sum = crc32c(&forged);
    forged.extend_from_slice(&sum.to_le_bytes());
    forged
}

/// A sockets section of 1 MiB can say it has a million records, 128 bytes
/// each in memory; no cell has more than [`rhizo_net::RECORDS_MAX`].
#[test]
fn forged_socket_counts_are_refused() {
    for count in [1 << 20, rhizo_net::RECORDS_MAX as u32 + 1] {
        let mut section = vec![0; 4 + (1 << 20)];
        section[..4].copy_from_slice(&count.to_le_bytes());
        let read = fits("sockets", forged(VERSION, 0, &section)).err();
        assert_eq!(read, Some(FormatError::BadSockets));
        assert!(fits("previous", forged(PREVIOUS, 0, &section)).is_err());
    }
}

/// A handles section can say it has a message for each 8 bytes, 32 bytes
/// each in memory; each waits on an endpoint, on which few do.
#[test]
fn forged_message_counts_are_refused() {
    let mut section = vec![0; 8 + (1 << 20)];
    section[4..8].copy_from_slice(&(1u32 << 17).to_le_bytes());
    let read = fits("messages", forged(VERSION, 1, &section)).err();
    assert_eq!(read, Some(FormatError::BadHandles));
}

/// A signals section can say any count of threads and queued signals; only
/// those its bytes hold are allocated, and no more than a cell queues.
#[test]
fn forged_signal_counts_are_refused() {
    let entries = (1 << 20) / 64;
    for (threads, queued) in [(u32::MAX, 0), (0, u32::MAX), (entries, 0), (0, 1 << 15)] {
        let mut section = vec![0; 40 + (1 << 20)];
        section[32..36].copy_from_slice(&threads.to_le_bytes());
        section[36..40].copy_from_slice(&queued.to_le_bytes());
        for i in 0..entries as usize {
            section[40 + i * 64] = 3; // the cell's only thread
        }
        let read = fits("signals", forged(VERSION, 2, &section)).err();
        assert_eq!(read, Some(FormatError::BadSignals));
    }
}

/// A cell with as many sockets, handles, messages waiting, signals and module
/// entries as the kernel lets one have: its snapshot is read, and takes no
/// more than was said.
#[test]
fn a_cell_at_its_bounds_is_read() {
    let mut files = Fs::new();
    files.set_limits(FD_MAX, FD_MAX);
    let mut n = 0;
    while files.socket_fd(n, false, false).is_ok() {
        n += 1;
    }
    let record = Record {
        family: Family::Unix,
        ty: Type::SeqPacket,
        state: Saved::Reset,
        local: None,
        opts: Options::default(),
        parked: Some(Park { boot: 5, key: 6 }),
    };
    let sockets = vec![record; n as usize];
    let label = |i: u32| Label::new(format!("{i:064}").as_bytes()).unwrap();
    let cells = (0..HANDLES_MAX).map(|i| Handle {
        kind: HandleKind::Cell,
        rights: Rights::MESSAGE,
        label: label(i),
        socket: None,
        link: None,
        park: Some((1, 1)),
    });
    let ends = (0..CHANNELS_MAX).map(|i| Handle {
        kind: HandleKind::Endpoint,
        rights: Rights::RECEIVE,
        label: label(i),
        socket: Some(i),
        link: Some(i),
        park: None,
    });
    let messages = (0..CHANNELS_MAX * QUEUE_MESSAGES_MAX)
        .map(|i| (i / QUEUE_MESSAGES_MAX, vec![7; i as usize % 3]))
        .collect();
    let sessions = (CHANNELS_MAX..n)
        .map(|socket| Session {
            label: label(socket),
            socket,
            model: [7; 32],
            temperature: 700,
            seed: 1,
            tokens: (0..100).collect(),
            kv: Vec::new(),
            turns: vec![vec![1]; socket as usize % 6],
            answers: vec![Vec::new(); (socket as usize % 4) * 21],
        })
        .collect();
    let handles = Handles {
        handles: cells.chain(ends).collect(),
        messages,
        sessions,
    };
    let mut signals = Signals::boxed();
    signals.thread_mut(3).mask = 1;
    while signals.post(SIGRTMIN, 0, Info::default()).is_ok() {}
    let state = Some(signals);
    let (mut snapshot, mem) = snapshot_of(&files, &sockets, &handles, state.clone());
    let entries: Vec<_> = (0..MODULE_ENTRIES_MAX as u32)
        .map(|i| Entry {
            module: label(i),
            version: label(i),
            caps: Caps {
                memory: 0,
                cpu_ns: 0,
                sockets: 0,
            },
            ask: false,
            egress_granted: false,
            unsigned: false,
        })
        .collect();
    let budget = Budget {
        children: 1,
        sockets: 1,
        memory: 1,
        cpu_ns: 1,
    };
    let mut spec = snapshot.tree().spec;
    spec.modules = Policy::new(budget, Approver::Host, &entries).unwrap();
    snapshot.set_tree(&spec);
    let read = fits("a full cell", snapshot.export(&mem, crc32c)).unwrap();
    assert_eq!(read.handles(), handles);
    assert_eq!(read.signal_state(0).map(|s| s.signals), state);
    // The same sockets, none of them parked for a cell made from bytes.
    let mut unparked = sockets;
    unparked.iter_mut().for_each(|r| r.parked = None);
    assert_eq!(read.sockets(), unparked);
}

/// Runs `f` while allocations of these `sizes` fail.
fn refusing<R>(sizes: std::ops::Range<usize>, f: impl FnOnce() -> R) -> R {
    REFUSED.set((sizes.start, sizes.end));
    let r = f();
    REFUSED.set((0, 0));
    r
}

/// A signal held for a suspended cell goes into its snapshot, which holds
/// its pages, in exactly the bytes it adds; without memory for them the
/// snapshot stays as it was.
#[test]
fn a_signal_is_not_recorded_without_memory() {
    let (taken, mem) = snapshot(&Fs::new(), &[], &Handles::default());
    let file = taken.export(&mem, crc32c);
    let mut held = fits("a cell", file.clone()).unwrap();
    let sent = [Notice {
        target: 3,
        tid: 0,
        sig: SIGTERM,
        domain: 0,
        info: Info::default(),
    }];
    assert_eq!(
        refusing(4096..usize::MAX, || held.post_signals(&sent)),
        None
    );
    assert_eq!(held.export(&mem, crc32c), file, "as it was");
    let start = HELD.get().0;
    HELD.set((start, start));
    assert_eq!(held.post_signals(&sent), Some(Signals::BYTES));
    let (now, most) = HELD.get();
    let added = held.export(&mem, crc32c).len() - file.len();
    assert!(now - start <= added as i64, "{} for {added}", now - start);
    assert!((most - start) as u64 <= held.post_room(1));
}

/// Longer files and handles go into a snapshot, which holds its pages, in
/// exactly the bytes they add; without memory for them it stays as it was.
/// Going back to shorter ones asks for none.
#[test]
fn files_and_handles_are_not_recorded_without_memory() {
    let mut files = Fs::new();
    files.write_file(b"/big", &[7; 64 << 10]).unwrap();
    let handles = Handles {
        messages: vec![(0, vec![7; 64 << 10])],
        ..Handles::default()
    };
    type Set<'a> = &'a dyn Fn(&mut Snapshot, bool) -> bool;
    let (no_files, no_handles) = (Fs::new(), Handles::default());
    let set_files = |s: &mut Snapshot, long| s.set_files(if long { &files } else { &no_files });
    let set_handles =
        |s: &mut Snapshot, long| s.set_handles(if long { &handles } else { &no_handles });
    for set in [&set_files as Set, &set_handles] {
        let (mut held, mem) = snapshot(&no_files, &[], &no_handles);
        let short = held.export(&mem, crc32c);
        assert!(!refusing(4096..usize::MAX, || set(&mut held, true)));
        assert_eq!(held.export(&mem, crc32c), short, "as it was");
        let start = HELD.get().0;
        assert!(set(&mut held, true));
        let grown = HELD.get().0 - start;
        let long = held.export(&mem, crc32c);
        assert!(long.len() > short.len() + (64 << 10));
        assert!(grown <= (long.len() - short.len()) as i64, "{grown}");
        assert!(refusing(1024..usize::MAX, || set(&mut held, false)));
        assert_eq!(held.export(&mem, crc32c), short, "back");
    }
}

/// A cell whose waiting calls cannot be marked is not restored; the room
/// said holds the marks.
#[test]
fn signals_are_not_restored_without_memory_for_the_marks() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(64));
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    let mut cell = Cell::new(3, pt.root(), 0x40_0000, 0x7fff_0000, 0x61_0000);
    let regs = *cell.regs();
    while cell.threads.len() < 100 {
        cell.threads.spawn(regs, 0).unwrap();
    }
    for t in cell.threads.iter_mut() {
        t.wait = Wait::Io { until: None };
    }
    cell.signals = Some(Signals::boxed());
    cell.signals.as_mut().unwrap().thread_mut(3).mask = 1;
    let taken = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &cell,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        |_, _| unreachable!("nothing shared"),
        false,
    );
    // Of the size of the marks, not of the thread table, which is larger.
    assert_eq!(refusing(4096..20_000, || taken.signal_state(0)), None);
    let start = HELD.get().0;
    HELD.set((start, start));
    let back = taken.signal_state(0).expect("memory");
    let took = (HELD.get().1 - start) as u64;
    assert!(took <= taken.signals_room(), "{took} bytes");
    assert_eq!(back.signals.threads.len(), 100, "each marked");
    assert_eq!(back.marks, 99 * Signals::THREAD_BYTES, "all but one new");
}
