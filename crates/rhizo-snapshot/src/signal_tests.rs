//! Format version 22: a cell's signal state (spec `snapshots`, "Signals in
//! snapshots" and "Signal state from a file is checked"; design D11 of
//! `add-signals`).

use super::*;
use proptest::prelude::*;
use rhizo_cell::signals::{
    Action, AltStack, Blocking, Info, SA_ONSTACK, SA_RESTART, SA_RESTORER, SA_SIGINFO, SIG_IGN,
    SIGCHLD, SIGKILL, SIGRTMIN, SIGSEGV, SIGSTOP, SIGTERM, SIGUSR1, SIGUSR2, UNBLOCKABLE, bit,
};
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::FakePhysicalMemory;
use rhizo_mm::paging::Aarch64;

/// Signal state with something of every kind, for a cell whose threads are
/// `tids`, valid on both architectures.
pub(crate) fn busy(tids: &[u32]) -> Box<Signals> {
    let info = |n: u64| Info {
        code: -(n as i32),
        pid: n as u32,
        addr: n << 40,
    };
    let mut s = Signals::boxed();
    let handled = Action {
        handler: 0x40_1000,
        flags: SA_RESTORER | SA_SIGINFO | SA_ONSTACK,
        restorer: 0x40_2000,
        mask: bit(SIGTERM) | bit(64),
    };
    s.set_action(SIGUSR1, handled).unwrap();
    s.set_action(64, handled).unwrap();
    let ignore = Action {
        handler: SIG_IGN,
        ..Action::default()
    };
    s.set_action(SIGTERM, ignore).unwrap();
    s.interval = 7_000;
    for (i, &tid) in tids.iter().enumerate() {
        let t = s.thread_mut(tid);
        t.mask = bit(SIGUSR1) | bit(SIGTERM) | bit(40);
        t.saved = (i == 0).then_some(bit(SIGUSR2));
        t.stack = AltStack {
            sp: 0x7000_0000,
            flags: 0,
            size: 0x4000,
        };
        t.blocking = match i % 3 {
            0 => Blocking::Suspend,
            1 => Blocking::TimedWait {
                set: bit(40),
                info: 0x60_0000,
            },
            _ => Blocking::Sleep { remaining: 1 },
        };
        // Its own, held by its block, with the cell's information.
        assert_eq!(s.post(SIGTERM, tid, info(3)), Ok(true));
        assert_eq!(s.post(40, tid, info(4)), Ok(true));
    }
    assert_eq!(s.post(SIGUSR1, 0, info(1)), Ok(true));
    assert_eq!(s.post(64, 0, info(2)), Ok(true));
    s
}

/// The section [`encode`](signals::encode) writes, without its length.
fn section(s: &Signals, left: u64) -> Vec<u8> {
    let mut b = Vec::new();
    signals::encode(Some(s), left, &mut b);
    assert_eq!(u64_at(&b, 0) as usize, b.len() - 8);
    b.split_off(8)
}

/// What no decoded state may hold: what would reach outside the cell, stop
/// `SIGKILL` or `SIGSTOP`, or take more than a cell may.
pub(crate) fn contained(s: &Signals) {
    for sig in 1..=64 {
        let a = s.action(sig);
        assert!(a.handler < USER_END && a.restorer < USER_END, "{a:?}");
        assert_eq!(a.mask & UNBLOCKABLE, 0);
        assert!(bit(sig) & UNBLOCKABLE == 0 || a == Action::default());
    }
    assert!(s.queued.len() <= rhizo_cell::signals::RT_QUEUED_MAX);
    assert!(s.queued.iter().all(|q| (SIGRTMIN..=64).contains(&q.sig)));
    assert_eq!(s.pending >> 31, 0);
    for t in &s.threads {
        assert_eq!((t.mask | t.saved.unwrap_or(0)) & UNBLOCKABLE, 0);
        assert_eq!(t.pending >> 31, 0);
        assert!(t.stack.sp < USER_END && t.stack.size <= USER_END - t.stack.sp);
    }
}

/// A cell of three threads (9, the current one, 10 and 11).
fn cell(mem: &mut FakePhysicalMemory, frames: &mut CountingFrames) -> Cell {
    let pt = PageTable::<Aarch64>::new(mem, &mut || frames.alloc()).unwrap();
    let mut c = Cell::new(9, pt.root(), 0x40_0123, 0x7fff_0000, 0x61_0000);
    let regs = *c.regs();
    assert_eq!(c.threads.spawn(regs, 0), Some(10));
    assert_eq!(c.threads.spawn(regs, 0), Some(11));
    c
}

/// `cell` captured at `now`, and as its export reads back.
fn both(c: &Cell, now: u64) -> [Snapshot; 2] {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(64));
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    let c = Cell {
        root: pt.root(),
        ..c.clone()
    };
    let snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        now,
        &mut mem,
        &mut frames,
        |_, _, _| unreachable!("nothing shared"),
        false,
        0,
    );
    let read = Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    [snap, read]
}

/// The cell of `snap` with its signal state, as the kernel resumes it at
/// `now`.
pub(crate) fn resumed(snap: &Snapshot, now: u64) -> Cell {
    let mut cell = snap.cell(5, 0, now);
    if snap.has_signals() {
        let state = snap.signal_state(now);
        (cell.signals, cell.threads.alarm) = (Some(state.signals), state.alarm);
    }
    cell
}

/// Spec `snapshots`, "Signals in snapshots": everything comes back, the
/// timer as time left; a cell without signal state has an empty section.
#[test]
fn signals_come_back_with_the_time_left() {
    let mut c = cell(&mut FakePhysicalMemory::new(), &mut CountingFrames::new(8));
    c.threads.block(Wait::Sleep(u64::MAX));
    for snap in both(&c, 1_000) {
        assert!(!snap.has_signals());
        assert_eq!(snap.signals_room(), 0);
        let back = resumed(&snap, 9_000);
        assert!(back.signals.is_none());
        assert_eq!(back.threads.alarm, u64::MAX);
        assert_eq!(back.threads.current().wait, Wait::Sleep(u64::MAX));
    }
    c.signals = Some(busy(&[9, 11]));
    for (alarm, now, then) in [
        (u64::MAX, 1_000, u64::MAX),
        (3_500, 1_000, 9_000 + 2_500),
        (500, 1_000, 9_001), // due: at once
    ] {
        c.threads.alarm = alarm;
        for snap in both(&c, now) {
            assert!(snap.has_signals());
            assert!(snap.signals_room() >= c.signals.as_ref().unwrap().bytes());
            let back = resumed(&snap, 9_000);
            assert_eq!(back.signals, c.signals);
            assert_eq!(back.threads.alarm, then);
        }
    }
}

/// The section stays where the sections around it are written again.
#[test]
fn signals_follow_the_sections_around_them() {
    let mut c = cell(&mut FakePhysicalMemory::new(), &mut CountingFrames::new(8));
    c.signals = Some(busy(&[10]));
    for mut snap in both(&c, 0) {
        let tree = snap.tree();
        let mut fs = Fs::new();
        fs.put_file(b"/more", &[1; 9000]).unwrap();
        assert!(snap.set_files(&fs));
        assert_eq!(resumed(&snap, 0).signals, c.signals);
        let handles = Handles {
            handles: vec![Handle {
                kind: HandleKind::Cell,
                rights: rhizo_cap::Rights::SIGNAL,
                label: rhizo_cap::Label::new(b"peer").unwrap(),
                socket: None,
                link: None,
                park: Some((1, 2)),
            }],
            ..Handles::default()
        };
        assert!(snap.set_handles(&handles));
        assert_eq!(snap.handles(), handles);
        assert_eq!(resumed(&snap, 0).signals, c.signals);
        assert_eq!(snap.tree(), tree);
        assert!(snap.files().stat(None, b"/more").is_ok());
    }
}

/// Design D11: the signals the host held for a suspended cell go into its
/// snapshot as into a live cell: ignored ones, and those for a thread it
/// does not have, are dropped; the same one again coalesces. One of a cell
/// with no signal state makes some, unless it is ignored.
#[test]
fn signals_held_for_a_suspended_cell_are_posted() {
    let notice = |sig, tid, pid| Notice {
        target: 9,
        tid,
        sig,
        domain: 1,
        info: Info {
            code: 0,
            pid,
            addr: 0,
        },
    };
    let mut c = cell(&mut FakePhysicalMemory::new(), &mut CountingFrames::new(8));
    c.threads.alarm = 5_000;
    c.signals = Some(busy(&[9]));
    for mut snap in both(&c, 1_000) {
        let tree = snap.tree();
        let posted = snap.post_signals(&[
            notice(SIGUSR2, 0, 3),
            notice(SIGUSR2, 0, 4),
            notice(SIGCHLD, 0, 5),
            notice(SIGUSR2, 10, 6),
            notice(SIGUSR2, 77, 7),
        ]);
        assert_eq!(posted, Some(Signals::THREAD_BYTES), "thread 10's entry");
        let back = resumed(&snap, 1_000);
        let s = back.signals.as_deref().unwrap();
        assert_eq!(s.pending, bit(SIGUSR1) | bit(SIGUSR2));
        assert_eq!(s.thread(10).unwrap().pending, bit(SIGUSR2));
        assert_eq!(s.infos[usize::from(SIGUSR2 - 1)].pid, 6, "the last sent");
        assert!(s.thread(77).is_none());
        assert_eq!(back.threads.alarm, 5_000);
        assert_eq!(snap.tree(), tree);
        let bytes = snap.export(&FakePhysicalMemory::new(), crc32c);
        let read = Snapshot::from_bytes(bytes, Machine::Aarch64, crc32c).unwrap();
        assert_eq!(read, snap);
    }
    c.signals = None;
    c.threads.alarm = u64::MAX;
    for mut snap in both(&c, 0) {
        assert_eq!(snap.post_signals(&[notice(SIGCHLD, 0, 1)]), Some(0));
        assert!(!snap.has_signals(), "ignored: nothing to record");
        assert_eq!(
            snap.post_signals(&[notice(SIGTERM, 0, 1)]),
            Some(Signals::BYTES)
        );
        let s = resumed(&snap, 0).signals.unwrap();
        assert_eq!(s.pending, bit(SIGTERM));
    }
}

/// Spec `snapshots`, "Forged handler" and the rest of what decoding
/// refuses, one word of a valid section at a time.
#[test]
fn signals_no_system_call_sets_are_refused() {
    let known = |tid| tid == 9 || tid == 10;
    let good = section(&busy(&[9, 10]), 5_000);
    let read = |b: &[u8], m| signals::decode(b, m, known);
    for m in [Machine::Aarch64, Machine::X86_64] {
        let back = read(&good, m).unwrap();
        assert_eq!(back, (Some(busy(&[9, 10])), 5_000));
    }
    // The actions are of SIGUSR1, SIGTERM and 64; two threads; the
    // information of SIGUSR1 and SIGTERM; three queued.
    let (action, thread) = (40, 40 + 3 * 32);
    let queued = thread + 2 * 64 + 2 * 16;
    assert_eq!(good.len(), queued + 3 * 24);
    let set = u64_at(&good, 24);
    let kinds = u64_at(&good, thread);
    let first = u64_at(&good, queued);
    let forged = [
        ("a pending real-time signal", 16, bit(SIGRTMIN)),
        (
            "an action on SIGKILL",
            24,
            set ^ bit(SIGUSR1) | bit(SIGKILL),
        ),
        (
            "an action on SIGSTOP",
            24,
            set ^ bit(SIGUSR1) | bit(SIGSTOP),
        ),
        ("another action", 24, set | bit(SIGSEGV)),
        ("one action less", 24, set ^ bit(64)),
        ("one thread more", 32, 3 | 3 << 32),
        ("one thread less", 32, 1 | 3 << 32),
        ("every thread", 32, u32::MAX as u64 | 3 << 32),
        ("one queued more", 32, 2 | 4 << 32),
        ("every signal queued", 32, 2 | (u32::MAX as u64) << 32),
        ("a kernel handler", action, 0xffff_8000_0000_0000),
        ("a handler past the cell", action, USER_END),
        ("an unknown flag", action + 8, SA_RESTORER | 0x100),
        ("a restorer and no flag", action + 8, SA_RESTART),
        ("a kernel restorer", action + 16, USER_END),
        ("a mask of SIGKILL", action + 24, bit(SIGKILL)),
        ("a mask of SIGSTOP", action + 24, bit(SIGSTOP)),
        ("a thread it does not have", thread, kinds + 7),
        ("thread 0", thread, kinds & !0xffff_ffff),
        ("a thread twice", thread, kinds + 1),
        ("an unknown call", thread, kinds ^ 7 << 32),
        ("a saved mask it says it has not", thread, kinds ^ 1 << 40),
        ("a stack it says it has not", thread, kinds ^ 1 << 48),
        ("a reserved byte", thread, kinds | 1 << 56),
        ("a thread blocking SIGKILL", thread + 8, bit(SIGKILL)),
        ("a thread's real-time signal", thread + 16, bit(40)),
        ("a kernel stack", thread + 24, USER_END),
        ("a stack into the kernel", thread + 32, USER_END),
        ("a saved mask of SIGSTOP", thread + 40, bit(SIGSTOP)),
        ("a word of no call", thread + 48, 1),
        ("a wait for SIGKILL", thread + 64 + 48, bit(SIGKILL)),
        ("a standard signal queued", queued, first & !0xff | 15),
        ("signal 0 queued", queued, first & !0xff),
        ("signal 65 queued", queued, first & !0xff | 65),
        ("signal 40 + 256 queued", queued, first | 256),
        ("queued for no thread", queued, first | 77 << 32),
    ];
    for (what, at, word) in forged {
        let mut b = good.clone();
        assert_ne!(u64_at(&b, at), word, "{what}");
        b[at..at + 8].copy_from_slice(&word.to_le_bytes());
        assert_eq!(read(&b, Machine::Aarch64), None, "{what}");
    }
    for len in 1..good.len() {
        assert_eq!(read(&good[..len], Machine::Aarch64), None, "{len} bytes");
    }
    // The queue is a cell's at most: 65 queued signals, all in the bytes.
    let mut full = Signals::new();
    while full.post(SIGRTMIN, 0, Info::default()).is_ok() {}
    let mut b = section(&full, 0);
    assert!(read(&b, Machine::Aarch64).is_some());
    let last = b[b.len() - 24..].to_vec();
    b.extend_from_slice(&last);
    b[36..40].copy_from_slice(&65u32.to_le_bytes());
    assert_eq!(read(&b, Machine::Aarch64), None, "65 queued");
    // On x86_64 a handler returns only through its restorer.
    let mut s = Signals::new();
    let bare = Action {
        handler: 0x40_1000,
        ..Action::default()
    };
    s.set_action(SIGUSR1, bare).unwrap();
    let b = section(&s, u64::MAX);
    assert!(read(&b, Machine::Aarch64).is_some());
    assert_eq!(read(&b, Machine::X86_64), None);
}

/// In a file, sealed as a hostile one is, such a section makes no cell.
#[test]
fn signals_forged_in_a_file_are_refused() {
    let mut c = cell(&mut FakePhysicalMemory::new(), &mut CountingFrames::new(8));
    c.signals = Some(busy(&[9]));
    let [snap, _] = both(&c, 0);
    let reads = |at: usize, word: u64| {
        let mut b = snap.bytes.clone();
        b[at..at + 8].copy_from_slice(&word.to_le_bytes());
        let sum = crc32c(&b);
        b.extend_from_slice(&sum.to_le_bytes());
        Snapshot::from_bytes(b, Machine::Aarch64, crc32c).err()
    };
    let at = snap.signals;
    let bad = Some(FormatError::BadSignals);
    assert_eq!(reads(at + 8 + 40, USER_END), bad, "a kernel handler");
    let thread = at + 8 + 40 + 3 * 32;
    let kinds = u64_at(&snap.bytes, thread);
    assert_eq!(reads(thread, kinds + 1), None, "thread 10");
    assert_eq!(reads(thread, kinds + 3), bad, "no thread 12");
    for len in [u64::MAX, u64_at(&snap.bytes, at) + 1] {
        assert_eq!(reads(at, len), Some(FormatError::Truncated));
    }
}

/// Spec `snapshots`, "A version-21 file": a version-21 file (the recorded
/// version-20 one, as the last version-21 code upgraded it) upgrades to
/// the same bytes with an empty signals section: default actions, nothing
/// blocked or pending, no timer. A damaged one is refused before
/// conversion. Read directly it is refused, being older than the previous
/// version (D20 of `add-cell-hierarchy`).
#[test]
fn version_21_file_upgrades() {
    let v21 = include_bytes!("../tests/data/version-21.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v21[8..12].try_into().unwrap()), 21);
    let read = |b: &[u8]| Snapshot::from_bytes(b.to_vec(), Machine::Aarch64, crc32c);
    let up = upgrade(v21.clone(), crc32c).unwrap();
    assert_eq!(up.len(), v21.len() + 8);
    assert_eq!(u32::from_le_bytes(up[8..12].try_into().unwrap()), VERSION);
    let new = super::cpu_tests::without_signals(&up);
    let old = &v21[..v21.len() - CHECKSUM];
    assert_eq!((&new[..8], &new[12..]), (&old[..8], &old[12..]));
    assert_eq!(upgrade_file(v21.clone(), crc32c), Ok(up.clone()));
    assert_eq!(read(&v21), Err(FormatError::Version(21)));
    let via = read(&up).unwrap();
    let cell = resumed(&via, 0);
    assert!(cell.signals.is_none());
    assert_eq!(cell.threads.alarm, u64::MAX);
    assert_eq!(via.tree().spec.label.as_bytes(), b"agent.v17");
    let mut bad = v21;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}

/// Spec `snapshots`, "A version-22 file": a version-22 file (the recorded
/// version-21 one, as the last version-22 code upgraded it) upgrades to
/// the same bytes and reads directly as its upgrade does, without a link.
/// A damaged one is refused before conversion.
#[test]
fn version_22_file_upgrades() {
    let v22 = include_bytes!("../tests/data/version-22.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v22[8..12].try_into().unwrap()), PREVIOUS);
    let read = |b: &[u8]| Snapshot::from_bytes(b.to_vec(), Machine::Aarch64, crc32c);
    let up = upgrade(v22.clone(), crc32c).unwrap();
    assert_eq!(u32::from_le_bytes(up[8..12].try_into().unwrap()), VERSION);
    let end = v22.len() - CHECKSUM;
    assert_eq!((&up[..8], &up[12..end]), (&v22[..8], &v22[12..end]));
    assert_eq!(up.len(), v22.len());
    let direct = read(&v22).unwrap();
    assert_eq!(direct, read(&up).unwrap(), "reading it is its upgrade");
    assert!(direct.files().marked().is_empty());
    // What version 22 did not know is refused in it, and read in 23.
    let file = |fs: &Fs| super::view_tests::exported_as(|_| {}, fs, &Handles::default());
    let mut linked = Fs::new();
    linked.symlink(b"/w", None, b"/l").unwrap();
    let mut shares = Fs::new();
    shares.mkdir(None, b"/w").unwrap();
    shares.share(b"/w", super::view_tests::lock).unwrap();
    let own = file(&shares);
    shares.is_a_copy(); // another could write there
    for (mut file, known) in [(own, true), (file(&shares), false), (file(&linked), false)] {
        assert!(read(&file).is_ok());
        let end = file.len() - CHECKSUM;
        file[8..12].copy_from_slice(&PREVIOUS.to_le_bytes());
        let sum = crc32c(&file[..end]);
        file[end..].copy_from_slice(&sum.to_le_bytes());
        match known {
            true => assert!(read(&file).is_ok()),
            false => assert_eq!(read(&file).err(), Some(FormatError::BadFiles)),
        }
    }
    let mut bad = v22;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}

/// Any state the system calls can leave a cell of threads 9, 10 and 11 in.
fn any_signals() -> impl Strategy<Value = Box<Signals>> {
    let action = (1u8..=64, 0u64..USER_END, any::<u64>(), any::<u64>());
    let thread = (
        9u32..=11,
        any::<u64>(),
        prop::option::of(any::<u64>()),
        prop::option::of(0u64..USER_END),
        0u8..5,
    );
    let sent = (1u8..=64, prop::sample::select(vec![0u32, 9, 10, 11]));
    (
        prop::collection::vec(action, 0..8),
        prop::collection::vec(thread, 0..4),
        prop::collection::vec((sent, any::<(i32, u32, u64)>()), 0..90),
        any::<u64>(),
    )
        .prop_map(|(actions, threads, sent, interval)| {
            let mut s = Signals::boxed();
            s.interval = interval;
            for (sig, handler, flags, mask) in actions {
                let flags = flags & rhizo_cell::signals::SA_KEPT | SA_RESTORER;
                let action = Action {
                    handler,
                    flags,
                    restorer: handler / 2,
                    mask,
                };
                let _ = s.set_action(sig, action);
            }
            for (tid, mask, saved, stack, call) in threads {
                let t = s.thread_mut(tid);
                t.mask = mask & !UNBLOCKABLE;
                t.saved = saved.map(|m| m & !UNBLOCKABLE);
                if let Some(sp) = stack {
                    t.stack = AltStack {
                        sp,
                        flags: 0,
                        size: (USER_END - sp) / 2,
                    };
                }
                t.blocking = match call {
                    0 => Blocking::None,
                    1 => Blocking::Sleep { remaining: mask },
                    2 => Blocking::Suspend,
                    _ => Blocking::TimedWait {
                        set: mask & !UNBLOCKABLE,
                        info: mask,
                    },
                };
            }
            for ((sig, tid), (code, pid, addr)) in sent {
                let _ = s.post(sig, tid, Info { code, pid, addr });
            }
            // Only what is pending has information worth keeping.
            let pending = s.threads.iter().fold(s.pending, |set, t| set | t.pending);
            for sig in (1..SIGRTMIN).filter(|&sig| pending & bit(sig) == 0) {
                s.infos[usize::from(sig - 1)] = Info::default();
            }
            s
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Every state comes back from a file as it was.
    #[test]
    fn signals_round_trip(s in any_signals(), left in 1..u64::MAX) {
        let mut c = cell(&mut FakePhysicalMemory::new(), &mut CountingFrames::new(8));
        c.signals = Some(s);
        c.threads.alarm = left;
        for snap in both(&c, 0) {
            let back = resumed(&snap, 0);
            prop_assert_eq!(&back.signals, &c.signals);
            prop_assert_eq!(back.threads.alarm, left);
        }
    }

    /// Bytes changed anywhere are refused, or read as a state that stays
    /// within the cell and is written again as the same bytes.
    #[test]
    fn signals_from_hostile_bytes_stay_within_the_cell(
        s in any_signals(),
        edits in prop::collection::vec((any::<usize>(), any::<u8>()), 0..4),
        cut in prop::option::weighted(0.1, any::<usize>()),
        x86 in any::<bool>(),
    ) {
        let mut b = section(&s, 5);
        let len = b.len();
        for (at, v) in edits {
            b[at % len] = v;
        }
        if let Some(at) = cut {
            b.truncate(at % len);
        }
        let machine = if x86 { Machine::X86_64 } else { Machine::Aarch64 };
        let known = |tid| (9..=11).contains(&tid);
        if let Some((Some(s), left)) = signals::decode(&b, machine, known) {
            contained(&s);
            prop_assert!(s.threads.iter().all(|t| known(t.tid)));
            prop_assert_eq!(section(&s, left), b);
        }
    }
}
