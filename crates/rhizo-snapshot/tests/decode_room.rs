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
use rhizo_hal::PhysicalMemory;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::cow::Frames;
use rhizo_mm::paging::{Aarch64, PageFlags, PageTable};
use rhizo_net::{Family, Options, Park, Record, Saved, Type};
use rhizo_snapshot::bundle::{self, BundleError, Reader};
use rhizo_snapshot::pieces::{Limits, Pieces, Reading};
use rhizo_snapshot::{
    FormatError, Handle, HandleKind, Handles, PREVIOUS, Session, Snapshot, VERSION, crc32c,
    crc32c_on,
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
        // Beside its page: what a fork wipes is in the tree section.
        &(WxRanges::default().with_wiped(vec![(0x70_0000, 0x70_1000)])).unwrap(),
        files,
        sockets,
        handles,
        0,
        &mut mem,
        &mut frames,
        |_, _, _| unreachable!("nothing shared"),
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
    restores("a full cell", &read);
    assert_eq!(read.handles(), handles);
    assert_eq!(Some(read.signal_state(0).signals), state);
    // The same sockets, none of them parked for a cell made from bytes.
    let mut unparked = sockets;
    unparked.iter_mut().for_each(|r| r.parked = None);
    assert_eq!(read.sockets(), unparked);
}

thread_local! {
    /// The bytes a reading in pieces asked for.
    static ASKED: Held<u64> = const { Held::new(0) };
}

/// Memory whose contents nobody asks for.
struct Nowhere;

impl PhysicalMemory for Nowhere {
    fn read_u64(&self, _: u64) -> u64 {
        0
    }
    fn write_u64(&mut self, _: u64, _: u64) {}
}

/// Reads `bytes`, a file or a bundle, out of pieces. Checks that it took no
/// more than it asked for, and that this was no more than the file's size,
/// once for what it copies and once for its frames, and `room`, whatever it
/// claims.
#[track_caller]
fn fits_in_pieces(what: &str, bytes: &[u8], room: u64) -> Result<(), BundleError> {
    let limits = Limits {
        machine: Machine::Aarch64,
        may: |more| {
            ASKED.set(ASKED.get().saturating_add(more));
            true
        },
        crc: crc32c,
        on: crc32c_on,
        release: |_, _, _| {},
        most: 1000,
    };
    let mut pieces = Pieces::with_room(bytes.len(), 1000).unwrap();
    let mut rest = bytes;
    while !rest.is_empty() {
        rest = &rest[pieces.push(rest)..];
    }
    let sum = crc32c(&bytes[..bytes.len() - 4]);
    let mut frames = CountingFrames::new(64);
    let start = HELD.get().0;
    HELD.set((start, start));
    ASKED.set(0);
    let read = match bytes.starts_with(bundle::MAGIC) {
        true => Reader::open(&pieces, sum, &limits).and_then(|mut reader| {
            while reader.part(&mut pieces, &limits, |reading, pieces| {
                reading.pages(pieces, &limits, &mut Nowhere, &mut frames)
            })? {}
            Ok(())
        }),
        false => Reading::open(&pieces, 0..bytes.len(), sum, &limits)
            .and_then(|mut reading| {
                while reading.together(&mut pieces, &limits, |_| None::<&Snapshot>)? {}
                while reading.pages(&mut pieces, &limits, &mut Nowhere, &mut frames)? {}
                Ok(())
            })
            .map_err(BundleError::Bundle),
    };
    let (took, asked) = ((HELD.get().1 - start) as u64, ASKED.get());
    assert!(took <= asked, "{what}: took {took}, asked {asked}");
    let most = 2 * bytes.len() as u64 + room;
    assert!(asked <= most, "{what}: asked {asked} of {most}");
    read
}

/// Whatever a file says it has, more than it is, takes no memory: counts of
/// threads, ranges and pages, pages of 2 MiB, lengths of sections, members of
/// a bundle and their lengths. Each is refused as when read whole.
#[test]
fn claims_past_the_file_take_nothing() {
    let (snap, mem) = snapshot(&Fs::new(), &[], &Handles::default());
    let file = snap.export(&mem, crc32c);
    let room = Snapshot::decode_room(&file);
    assert_eq!(fits_in_pieces("as it is", &file, room), Ok(()));
    let files = snap.files_bytes();
    let files_at = file.windows(files.len()).position(|w| w == files).unwrap() - 8;
    let record = files_at - 4096 - 24;
    let sealed = |mut b: Vec<u8>, at: usize, claim: &[u8]| {
        b[at..at + claim.len()].copy_from_slice(claim);
        let end = b.len() - 4;
        let sum = crc32c(&b[..end]);
        b[end..].copy_from_slice(&sum.to_le_bytes());
        b
    };
    let len = file.len() as u32;
    let mut claims = vec![
        ("ranges", 14, vec![0xff; 2]),
        ("large", record + 16, vec![1]),
    ];
    for count in [2, len / 24, len, 1 << 24, u32::MAX] {
        claims.push(("pages", 16, count.to_le_bytes().to_vec()));
        claims.push(("threads", 20, count.to_le_bytes().to_vec()));
    }
    for bytes in [len as u64, 1 << 40, i64::MAX as u64, u64::MAX] {
        claims.push(("files", files_at, bytes.to_le_bytes().to_vec()));
        let sockets_at = files_at + 8 + files.len();
        claims.push(("sockets", sockets_at, bytes.to_le_bytes().to_vec()));
    }
    let members = [(None, file.clone()), (Some(0), file.clone())];
    let two = bundle::encode(Machine::Aarch64, &members, crc32c);
    for (what, at, claim) in claims {
        let forged = sealed(file.clone(), at, &claim);
        let error = Snapshot::from_bytes(forged.clone(), Machine::Aarch64, crc32c).unwrap_err();
        let read = fits_in_pieces(what, &forged, room);
        assert_eq!(read, Err(BundleError::Bundle(error)), "{what} {claim:?}");
        // The same of a member.
        let members = [(None, forged), (Some(0), file.clone())];
        let forged = bundle::encode(Machine::Aarch64, &members, crc32c);
        let read = fits_in_pieces(what, &forged, room);
        assert_eq!(read, Err(BundleError::Member(0, error)), "{what} {claim:?}");
    }
    let past = [two.len() as u64, 1 << 40, u64::MAX].map(|n| (24, n.to_le_bytes().to_vec()));
    let many = [3, 1 << 20, u32::MAX].map(|n: u32| (16, n.to_le_bytes().to_vec()));
    for (at, claim) in past.into_iter().chain(many) {
        let forged = sealed(two.clone(), at, &claim);
        let error = bundle::decode(&forged, Machine::Aarch64, crc32c).unwrap_err();
        let read = fits_in_pieces("bundle", &forged, 2 * room);
        assert_eq!(read, Err(error), "{at} {claim:?}");
    }
}

/// As many members as a bundle can say it has, each of no bytes, and as many
/// links as a member can have: the table of the members and what checking
/// their links takes is asked for as the rest is, and refused without memory.
#[test]
fn tables_of_a_bundle_are_asked_for() {
    let table = |n: usize| (n * size_of::<(Option<u32>, Snapshot)>()) as u64;
    let empty = |i: usize| (i.checked_sub(1).map(|_| 0), Vec::new());
    let members: Vec<_> = (0..1 << 16).map(empty).collect();
    let many = bundle::encode(Machine::Aarch64, &members, crc32c);
    let read = fits_in_pieces("empty members", &many, table(members.len()));
    assert_eq!(read, Err(BundleError::Member(0, FormatError::Truncated)));
    let limits = |may| Limits {
        machine: Machine::Aarch64,
        may,
        crc: crc32c,
        on: crc32c_on,
        release: |_, _, _| {},
        most: 1000,
    };
    let mut pieces = Pieces::with_room(many.len(), many.len()).unwrap();
    pieces.push(&many);
    let sum = crc32c(&many[..many.len() - 4]);
    let full = Some(BundleError::Bundle(FormatError::NoMemory));
    let open = |may| Reader::open(&pieces, sum, &limits(may)).err();
    assert_eq!(open(|_| false), full);
    assert_eq!(refusing(4096..usize::MAX, || open(|_| true)), full);

    let mut files = Fs::new();
    let ends = (0..CHANNELS_MAX).map(|i| Handle {
        kind: HandleKind::Endpoint,
        rights: Rights::RECEIVE,
        label: Label::new(b"").unwrap(),
        socket: Some(i),
        link: Some(i),
        park: None,
    });
    let sockets: Vec<_> = (0..CHANNELS_MAX)
        .map(|i| {
            files.socket_fd(i, false, false).unwrap();
            Record {
                family: Family::Unix,
                ty: Type::SeqPacket,
                state: Saved::Reset,
                local: None,
                opts: Options::default(),
                parked: None,
            }
        })
        .collect();
    let handles = Handles {
        handles: ends.collect(),
        messages: (0..CHANNELS_MAX * QUEUE_MESSAGES_MAX)
            .map(|i| (i / QUEUE_MESSAGES_MAX, Vec::new()))
            .collect(),
        ..Handles::default()
    };
    let (linked, mem) = snapshot(&files, &sockets, &handles);
    let (alone, _) = snapshot(&Fs::new(), &[], &Handles::default());
    let member = linked.export(&mem, crc32c);
    let room = 2 * Snapshot::decode_room(&member) + 2 * member.len() as u64;
    let members = [(None, alone.export(&mem, crc32c)), (Some(0), member)];
    let file = bundle::encode(Machine::Aarch64, &members, crc32c);
    assert_eq!(fits_in_pieces("links", &file, room), Ok(()));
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

/// The threads whose calls are made again add nothing to the state restored,
/// which fits in the room said.
#[test]
fn signals_restored_take_the_room_said() {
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
        |_, _, _| unreachable!("nothing shared"),
        false,
    );
    let start = HELD.get().0;
    HELD.set((start, start));
    let back = taken.signal_state(0);
    let took = (HELD.get().1 - start) as u64;
    assert!(took <= taken.signals_room(), "{took} bytes");
    assert_eq!(Some(back.signals), cell.signals);
}

/// The most bytes this thread held during `op`, beyond what it held before,
/// and what `op` returned.
fn most<R>(op: impl FnOnce() -> R) -> (u64, R) {
    let start = HELD.get().0;
    HELD.set((start, start));
    let done = op();
    ((HELD.get().1 - start) as u64, done)
}

/// Decodes all that a restore of `snapshot` does, handles and sockets a
/// second time, and checks that it takes no more than
/// [`Snapshot::restore_room`] says.
#[track_caller]
fn restores(what: &str, snapshot: &Snapshot) {
    let (walk, room) = most(|| snapshot.restore_room(snapshot.files_room()));
    assert_eq!(walk, 0, "the walk allocates nothing");
    let (took, _) = most(|| {
        let once = (snapshot.handles(), snapshot.sockets());
        let state = snapshot.signal_state(0);
        (snapshot.cell(9, 0, 0), snapshot.files(), once, state).0.id
            + snapshot.handles().sessions.len() as u32
    });
    assert!(took <= room, "{what}: took {took}, {room} said");
}

/// Files of `mib` MiB in all, in files of 1 MiB, and `names` empty ones.
fn files_of(mib: usize, names: usize) -> Fs {
    let mut files = Fs::new();
    for i in 0..mib {
        let data = vec![i as u8; 1 << 20];
        files
            .write_file(format!("/f{i}").as_bytes(), &data)
            .unwrap();
    }
    for i in 0..names {
        files.write_file(format!("/n{i}").as_bytes(), b"").unwrap();
    }
    files
}

/// A restore takes no more memory than was asked for (change
/// `resume-files-once`), whatever its cell holds most of.
#[test]
fn restoring_takes_what_was_said() {
    for (mib, names) in [(0, 0), (0, 2000), (8, 0), (3, 500)] {
        let (snapshot, _mem) = snapshot(&files_of(mib, names), &[], &Handles::default());
        restores(&format!("{mib} MiB, {names} names"), &snapshot);
        assert!(
            snapshot.restore_room(snapshot.files_room())
                < ((mib as u64) << 20) * 5 / 4 + (names as u64 + 32) * 2048
        );
    }
    let (mut plain, _mem) = snapshot(&Fs::new(), &[], &Handles::default());
    plain.mark_plain_files();
    assert_eq!(
        plain.restore_room(plain.files_room()),
        0,
        "nothing of its own"
    );
}

/// A capture takes no more than was asked for: its records, files, sockets,
/// handles and signals, and the lists of them.
#[test]
fn capturing_takes_what_was_said() {
    let mut files = files_of(4, 100);
    files.set_limits(FD_MAX, FD_MAX);
    let mut n = 0;
    while files.socket_fd(n, false, false).is_ok() {
        n += 1;
    }
    let path = vec![b'p'; 108];
    let record = || Record {
        family: Family::Unix,
        ty: Type::Stream,
        state: Saved::Reset,
        local: Some(rhizo_net::Addr::Unix {
            name: 1,
            path: path.clone(),
        }),
        opts: Options::default(),
        parked: Some(Park { boot: 5, key: 6 }),
    };
    let handle = |i: u32, socket: Option<u32>| Handle {
        kind: match socket {
            Some(_) => HandleKind::Endpoint,
            None => HandleKind::Cell,
        },
        rights: Rights::MESSAGE,
        label: Label::new(format!("{i:064}").as_bytes()).unwrap(),
        socket,
        link: None,
        park: socket.is_none().then_some((1, 1)),
    };
    let mut signals = Signals::boxed();
    for tid in 1..500 {
        signals.thread_mut(tid).mask = 1;
    }
    while signals.post(SIGRTMIN, 0, Info::default()).is_ok() {}
    for (files, sockets, handles, signals) in [
        (Fs::new(), 0, 0, None),
        (files.clone(), n, HANDLES_MAX as usize, None),
        (files, n, 0, Some(signals)),
    ] {
        let mut cell = Cell::new(3, 0, 0x40_0000, 0x7fff_0000, 0x61_0000);
        cell.signals = signals.clone();
        let room = Snapshot::capture_room(&cell, 1, &files, handles);
        let (took, _) = most(|| {
            let (mut records, mut held) = (Vec::new(), Vec::new());
            (0..sockets).for_each(|_| records.push(record()));
            (0..handles).for_each(|i| held.push(handle(i as u32, None)));
            (0..sockets.min(CHANNELS_MAX)).for_each(|i| held.push(handle(i, Some(i))));
            let handles = Handles {
                handles: held,
                ..Handles::default()
            };
            snapshot_of(&files, &records, &handles, signals)
        });
        // Its page, and the fake memory it is in.
        let room = room + 64 * 4096;
        assert!(took <= room, "took {took}, {room} said");
    }
}

/// The pages of a snapshot come back as they were once the rest of it is
/// forgotten, whose memory is free then.
#[test]
fn pages_come_back_without_the_sections() {
    let (mut snapshot, _mem) = snapshot(&files_of(4, 0), &[], &Handles::default());
    let pages = |s: &Snapshot| -> Vec<_> {
        let of = |p: rhizo_snapshot::Page<'_>| (p.virt, p.flags, format!("{:?}", p.data));
        (0..s.pages()).map(|i| of(s.page(i))).collect()
    };
    let (was, tree) = (pages(&snapshot), snapshot.tree());
    let held = HELD.get().0;
    snapshot.forget_sections();
    let freed = held - HELD.get().0;
    assert!(freed >= 4 << 20, "{freed} bytes");
    assert_eq!(pages(&snapshot), was);
    assert_eq!(snapshot.find(0x60_0010), Some(0));
    assert!(!tree.wiped.is_empty());
    assert_eq!(snapshot.tree(), tree, "pages still ask what is wiped");
    assert_eq!(snapshot.files_bytes(), []);
    assert_eq!((snapshot.sockets(), snapshot.handles()), Default::default());
    assert!(!snapshot.has_sockets() && !snapshot.has_handles() && !snapshot.has_signals());
    snapshot.forget_sections(); // once more changes nothing
    assert_eq!(pages(&snapshot), was);
}
