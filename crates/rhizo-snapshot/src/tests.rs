use super::*;
use rhizo_cell::space;
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
use rhizo_mm::paging::{Aarch64, X86_64};

const RW: PageFlags = PageFlags::USER
    .union(PageFlags::WRITABLE)
    .union(PageFlags::NO_EXECUTE);
const RX: PageFlags = PageFlags::USER;

/// The release of snapshots of cells that share no page.
fn unshared(phys: u64, _: PageSize, _: Option<&Meter>) {
    unreachable!("{phys:#x} was never shared");
}

/// A cell with a code page, a written data page and a 2 MiB region.
fn cell<F: EntryFormat>(mem: &mut FakePhysicalMemory, frames: &mut CountingFrames) -> Cell {
    let mut tlb = RecordingTlb::default();
    let pt = PageTable::<F>::new(mem, &mut || frames.alloc()).unwrap();
    space::map_anonymous(&pt, mem, &mut tlb, frames, 0x40_0000, 0x1000, RX).unwrap();
    space::map_anonymous(&pt, mem, &mut tlb, frames, 0x60_0000, 0x1000, RW).unwrap();
    space::map_anonymous(&pt, mem, &mut tlb, frames, 0x4000_0000_0000, 2 << 20, RW).unwrap();
    rhizo_cell::memory::copy_to(&pt, mem, 0x60_0ffc, b"data").unwrap();
    rhizo_cell::memory::copy_to(&pt, mem, 0x4000_001f_fff8, b"big page").unwrap();
    let mut c = Cell::new(9, pt.root(), 0x40_0123, 0x7fff_0000, 0x61_0000);
    let r = c.regs_mut();
    r.gpr[30] = 0xfeed;
    r.tls = 0x1234;
    r.fp.0[5] = 0x4009_21fb_5444_2d18; // pi, in V2 / XMM
    r.fp.0[65] = 0x10; // FPSR
    c.mmap_next = 0x4000_0020_0000;
    c.quota = rhizo_cell::quota::Quota {
        memory: 32 << 20,
        cpu_ns: 7_000_000,
        files: 64,
        sockets: 3,
    };
    c.cpu_ns = 1234;
    c
}

/// `cell` with three threads: the first sleeping until 1077, a second
/// waiting on a futex until 2000, a third waiting on one without timeout;
/// the third is current (it ran last), so the order is third, first, second.
fn threaded<F: EntryFormat>(mem: &mut FakePhysicalMemory, frames: &mut CountingFrames) -> Cell {
    let mut c = cell::<F>(mem, frames);
    c.threads.current_mut().clear_tid = 0x60_0ff0;
    let mut regs = *c.regs();
    regs.tls = 0x5555;
    regs.gpr[0] = 0;
    assert_eq!(c.threads.spawn(regs, 0x60_0ff4), Some(10));
    regs.fp.0[0] = 3;
    assert_eq!(c.threads.spawn(regs, 0), Some(11));
    c.threads.block(Wait::Sleep(1077));
    assert!(c.threads.next(1000));
    c.threads.block(Wait::Futex {
        addr: 0x60_0ff4,
        bitset: 6,
        until: Some(2000),
    });
    assert!(c.threads.next(1000));
    c.threads.block(Wait::Futex {
        addr: 0x60_0ff8,
        bitset: u32::MAX,
        until: None,
    });
    assert!(!c.threads.next(1000));
    c
}

fn round_trip<F: EntryFormat>() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let original = threaded::<F>(&mut mem, &mut frames);
    let snap = Snapshot::capture::<F>(
        Machine::Aarch64,
        &original,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        1000,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    assert_eq!(
        snap,
        Snapshot::capture::<F>(
            Machine::Aarch64,
            &original,
            &[],
            &WxRanges::default(),
            &Fs::new(),
            &[],
            &Handles::default(),
            1000,
            &mut mem,
            &mut frames,
            unshared,
            false,
            0
        ),
        "deterministic"
    );
    let mut snap = snap;
    assert!(!snap.plain_files());
    snap.mark_files(true);
    assert!(snap.plain_files(), "the kernel's note");
    let mut snap =
        Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    assert!(!snap.plain_files(), "not in the bytes");
    assert_eq!(snap.pages(), 3);
    assert_eq!(snap.page(2).size, PageSize::Large);
    assert_eq!(snap.find(0x60_0fff), Some(1));
    assert_eq!(snap.find(0x60_1000), None);

    let pt = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
    for i in 0..snap.pages() {
        snap.restore_page(i, &pt, &mut mem, &mut frames).unwrap();
    }
    let restored = snap.cell(10, pt.root(), 1000);
    assert_eq!(
        restored.threads, original.threads,
        "same threads, same order"
    );
    // Deadlines are time left: resumed later, they move with the clock.
    let later = snap.threads(5000);
    let waits: Vec<Wait> = later.iter().map(|t| t.wait).collect();
    assert_eq!(
        waits[..2],
        [
            Wait::Futex {
                addr: 0x60_0ff8,
                bitset: u32::MAX,
                until: None
            },
            Wait::Sleep(5077),
        ]
    );
    assert_eq!(later.next_tid(), 12);
    assert_eq!(
        (
            restored.brk,
            restored.mmap_next,
            restored.quota,
            restored.cpu_ns
        ),
        (
            original.brk,
            original.mmap_next,
            original.quota,
            original.cpu_ns
        )
    );
    let mut buf = [0u8; 8];
    rhizo_cell::memory::copy_from(&pt, &mem, 0x4000_001f_fff8, &mut buf).unwrap();
    assert_eq!(&buf, b"big page");
    rhizo_cell::memory::copy_from(&pt, &mem, 0x60_0ffc, &mut buf[..4]).unwrap();
    assert_eq!(&buf[..4], b"data");
    assert_eq!(pt.translate(&mem, 0x40_0000).unwrap().flags, RX);
    // The restored cell captures to the same bytes (same state, same memory).
    let again = Snapshot::capture::<F>(
        Machine::Aarch64,
        &Cell { id: 9, ..restored },
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        1000,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    assert_eq!(again, snap);
}

#[test]
fn round_trip_aarch64() {
    round_trip::<Aarch64>();
}

/// A write-or-execute page, writing and running.
const WX: PageFlags = space::WX_WRITING;
const WX_RUNNING: PageFlags = PageFlags::USER.union(PageFlags::WRITE_OR_EXEC);

/// Write-or-execute pages keep their state and contents, and the cell its
/// write-or-execute ranges, through a snapshot (spec `snapshots`, design D7
/// of `node-jit`).
fn wx_pages_and_ranges_travel<F: EntryFormat>() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let mut tlb = RecordingTlb::default();
    let c = cell::<F>(&mut mem, &mut frames);
    let pt = PageTable::<F>::from_root(c.root);
    for at in [0x70_0000, 0x70_1000] {
        space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, at, 0x1000, WX).unwrap();
        rhizo_cell::memory::copy_to(&pt, &mut mem, at, &at.to_le_bytes()).unwrap();
    }
    assert_eq!(pt.resolve_exec(&mut mem, &mut frames, 0x70_1000), Ok(true));
    let mut wx = WxRanges::default();
    wx.add(0x70_0000, 0x80_0000).unwrap();
    wx.add(0x90_0000, 0x90_2000).unwrap();
    let snap = Snapshot::capture::<F>(
        Machine::Aarch64,
        &c,
        &[],
        &wx,
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    let mut snap =
        Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    assert_eq!(snap.wx(), wx);
    let pt = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
    for i in 0..snap.pages() {
        snap.restore_page(i, &pt, &mut mem, &mut frames).unwrap();
    }
    for (at, flags) in [(0x70_0000, WX), (0x70_1000, WX_RUNNING)] {
        assert_eq!(pt.translate(&mem, at).unwrap().flags, flags, "{at:#x}");
        let mut word = [0; 8];
        rhizo_cell::memory::copy_from(&pt, &mem, at, &mut word).unwrap();
        assert_eq!(u64::from_le_bytes(word), at);
    }
}

#[test]
fn wx_pages_and_ranges_travel_aarch64() {
    wx_pages_and_ranges_travel::<Aarch64>();
}

#[test]
fn wx_pages_and_ranges_travel_x86_64() {
    wx_pages_and_ranges_travel::<X86_64>();
}

/// A write-or-execute record writable and executable, or neither, and
/// ranges that break their rules are refused (spec `snapshots`).
#[test]
fn rejects_bad_wx_records_and_ranges() {
    let good = sample();
    let check = |bytes: Vec<u8>, err| {
        assert_eq!(
            Snapshot::from_bytes(sealed(bytes), Machine::Aarch64, crc32c),
            Err(err)
        )
    };
    let rec0 = HEADER + STATE + THREAD;
    for (flags, ok) in [
        (0b1011, false),
        (0b1110, false),
        (0b1111, true),
        (0b1010, true),
    ] {
        let mut b = good.clone();
        b[rec0 + 17] = flags; // the code page
        match ok {
            true => assert!(
                Snapshot::from_bytes(sealed(b), Machine::Aarch64, crc32c).is_ok(),
                "{flags:#b}"
            ),
            false => check(b, FormatError::BadPage { index: 0 }),
        }
    }
    // Ranges after the threads, counted in the header.
    let with = |ranges: &[(u64, u64)]| {
        let mut b = good[..rec0].to_vec();
        b[14..16].copy_from_slice(&(ranges.len() as u16).to_le_bytes());
        for &(s, e) in ranges {
            b.extend_from_slice(&s.to_le_bytes());
            b.extend_from_slice(&e.to_le_bytes());
        }
        b.extend_from_slice(&good[rec0..]);
        sealed(b)
    };
    let snap =
        Snapshot::from_bytes(with(&[(0x1_1000, 0x1_3000)]), Machine::Aarch64, crc32c).unwrap();
    assert_eq!(snap.wx().ranges(), &[(0x1_1000, 0x1_3000)]);
    assert_eq!(snap.find(0x60_0000), Some(1), "records after the ranges");
    for bad in [
        &[(0x1_1000, 0x1_1000)][..],
        &[(0x1_1001, 0x1_2000)],
        &[(0x1_3000, 0x1_4000), (0x1_1000, 0x1_2000)],
        &[(0x1_1000, 0x1_2000), (0x1_2000, 0x1_3000)],
        &[(0x1_1000, USER_END + 0x1000)],
        &[(USER_START - 0x1000, USER_START + 0x1000)],
    ] {
        check(with(bad), FormatError::BadRanges);
    }
    let many: Vec<_> = (0..=space::MAX_WX_RANGES as u64)
        .map(|i| (0x1_2000 * (i + 1), 0x1_2000 * (i + 1) + 0x1_1000))
        .collect();
    check(with(&many), FormatError::BadRanges);
    let mut cut = with(&[(0x1_1000, 0x1_3000)]);
    cut[14] = 200; // the records read as ranges
    assert!(Snapshot::from_bytes(sealed(cut), Machine::Aarch64, crc32c).is_err());
}

#[test]
fn round_trip_x86_64() {
    round_trip::<X86_64>();
}

#[test]
fn files_travel_with_the_snapshot() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    let mut fs = Fs::new();
    fs.put_file(b"/in/data.txt", b"input").unwrap();
    fs.chdir(b"/in").unwrap();
    let snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &fs,
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    let snap = Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    let back = snap.files();
    assert_eq!(back.getcwd().unwrap(), b"/in");
    assert_eq!(back.stat(None, b"data.txt").unwrap().size, 5);
    // A files section that does not decode is refused (its last byte is
    // just before the sockets section: a length and an empty list, then
    // the empty handles and signals sections, the tree section with the
    // defaults, then the checksum).
    let mut bytes = snap.export(&mem, crc32c);
    let after = handles::EMPTY + 8 + (8 + tree::FIXED + tree::IDS + tree::CPU);
    let last = bytes.len() - 13 - after - CHECKSUM;
    bytes[last] ^= 0xff;
    assert_eq!(
        Snapshot::from_bytes(sealed(bytes), Machine::Aarch64, crc32c),
        Err(FormatError::BadFiles)
    );
}

#[test]
fn socket_records_travel_one_per_descriptor() {
    use rhizo_net::{Family, Options, Record, Saved, Type};
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    let listener = Record {
        family: Family::Inet,
        ty: Type::Stream,
        state: Saved::Listening(4),
        local: Some(rhizo_net::Addr::Inet {
            ip: [127, 0, 0, 1],
            port: 80,
        }),
        opts: Options::default(),
        parked: None,
    };
    let mut fs = Fs::new();
    let fd = fs.socket_fd(0, false, false).unwrap();
    let snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &fs,
        std::slice::from_ref(&listener),
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    let snap = Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    assert!(snap.has_sockets());
    assert_eq!(snap.sockets(), std::slice::from_ref(&listener));
    assert_eq!(snap.files().socket(fd), Ok(0));
    // A cell without sockets: nothing to decode on resume.
    let none = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    let none = Snapshot::from_bytes(none.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    assert!(!none.has_sockets());
    assert_eq!(none.sockets(), []);
    let mut refused = |fs: &Fs, records: &[Record]| {
        let snap = Snapshot::capture::<Aarch64>(
            Machine::Aarch64,
            &c,
            &[],
            &WxRanges::default(),
            fs,
            records,
            &Handles::default(),
            0,
            &mut mem,
            &mut frames,
            unshared,
            false,
            0,
        );
        Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c)
    };
    assert_eq!(
        refused(&fs, &[]),
        Err(FormatError::BadSockets),
        "a descriptor without its record"
    );
    assert_eq!(
        refused(&Fs::new(), std::slice::from_ref(&listener)),
        Err(FormatError::BadSockets),
        "a record without its descriptor"
    );
    let mut twice = fs.clone();
    twice.socket_fd(0, false, false).unwrap();
    assert_eq!(
        refused(&twice, &[listener]),
        Err(FormatError::BadSockets),
        "one record, two holders"
    );
}

#[test]
fn parked_connections_stay_with_their_cell() {
    use rhizo_net::{Family, Options, Park, Record, Saved, Type};
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    let parked = Record {
        family: Family::Unix,
        ty: Type::Stream,
        state: Saved::Reset,
        local: None,
        opts: Options {
            no_delay: true,
            ..Options::default()
        },
        parked: Some(Park {
            boot: 0x1234_5678_9abc_def0,
            key: 42,
        }),
    };
    let mut fs = Fs::new();
    let fd = fs.socket_fd(0, false, false).unwrap();
    let snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &fs,
        std::slice::from_ref(&parked),
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    // The cell suspended here names what it parked; its bytes do not.
    assert_eq!(snap.sockets(), std::slice::from_ref(&parked));
    let mut bytes = snap.export(&mem, crc32c);
    let back = Snapshot::from_bytes(bytes.clone(), Machine::Aarch64, crc32c).unwrap();
    let unparked = Record {
        parked: None,
        ..parked
    };
    assert_eq!(back.sockets(), [unparked]);
    assert_eq!(back.files().socket(fd), Ok(0));
    // The last byte of the section belongs to the record: cut, it is refused.
    bytes.remove(bytes.len() - CHECKSUM - 1);
    assert!(Snapshot::from_bytes(sealed(bytes), Machine::Aarch64, crc32c).is_err());
}

/// `bytes` (an exported snapshot, edited) with its checksum made right
/// again, so that what follows the header is what gets checked.
fn sealed(mut bytes: Vec<u8>) -> Vec<u8> {
    if let Some(end) = bytes.len().checked_sub(CHECKSUM) {
        let sum = crc32c(&bytes[..end]);
        bytes[end..].copy_from_slice(&sum.to_le_bytes());
    }
    bytes
}

fn sample() -> Vec<u8> {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    )
    .export(&mem, crc32c)
}

#[test]
fn rejects_what_it_cannot_resume() {
    let good = sample();
    let refused =
        |bytes: Vec<u8>| Snapshot::from_bytes(bytes, Machine::Aarch64, crc32c).unwrap_err();
    let check = |bytes: Vec<u8>, err| assert_eq!(refused(sealed(bytes)), err);
    check(good[..30].to_vec(), FormatError::Truncated);
    // Cut or damaged after the header, a file fails its checksum.
    assert_eq!(
        refused(good[..good.len() - 1].to_vec()),
        FormatError::Checksum
    );
    let mut b = good.clone();
    b[HEADER + STATE + 6 * 8] ^= 1;
    assert_eq!(refused(b), FormatError::Checksum);
    check(good[..good.len() - 1].to_vec(), FormatError::Truncated);
    let mut b = good.clone();
    b[0] = b'X';
    check(b, FormatError::BadMagic);
    let mut b = good.clone();
    b[8] = (VERSION + 1) as u8; // a later format
    check(b, FormatError::Version(VERSION + 1));
    assert_eq!(
        Snapshot::from_bytes(good.clone(), Machine::X86_64, crc32c),
        Err(FormatError::Machine {
            expected: 62,
            found: 183
        })
    );
    let rec0 = HEADER + STATE + THREAD;
    let mut b = good.clone();
    b[rec0 + 17] = 0b011; // writable and executable
    check(b, FormatError::BadPage { index: 0 });
    let mut b = good.clone();
    b[rec0 + RECORD..rec0 + RECORD + 8].copy_from_slice(&0x40_0000u64.to_le_bytes());
    check(b, FormatError::BadPage { index: 1 }); // overlaps page 0
    let mut b = good.clone();
    b[rec0 + 2 * RECORD + 16] = 1;
    b[rec0 + 2 * RECORD..rec0 + 2 * RECORD + 8].copy_from_slice(&0x4000_0000_1000u64.to_le_bytes());
    check(b, FormatError::BadPage { index: 2 }); // misaligned 2 MiB page
    let mut b = good.clone();
    b[rec0..rec0 + 8].copy_from_slice(&0xffff_8000_0000_0000u64.to_le_bytes());
    check(b, FormatError::BadPage { index: 0 }); // kernel address
    let mut b = good.clone();
    b[rec0..rec0 + 8].copy_from_slice(&(USER_START - 0x1000).to_le_bytes());
    check(b, FormatError::BadPage { index: 0 }); // below the cell
    let mut b = good.clone();
    b[rec0..rec0 + 8].copy_from_slice(&USER_START.to_le_bytes());
    assert!(Snapshot::from_bytes(sealed(b), Machine::Aarch64, crc32c).is_ok());
    // A heap or a mapping cursor no cell has: `brk_start`, `brk` and
    // `mmap_next`, the first words of the state.
    const KERNEL: u64 = 0xffff_8000_0000_0000;
    const STACK: u64 = rhizo_cell::STACK_TOP;
    for (state, ok) in [
        ([USER_START, USER_START, MMAP_BASE], true),
        ([USER_END, USER_END, KV_BASE], true),
        ([0, 0, MMAP_BASE], false),
        ([0, 0x61_0000, MMAP_BASE], false),
        ([0x61_0000, 0x60_0000, MMAP_BASE], false),
        ([0x61_0000, MMAP_BASE + 1, MMAP_BASE], false),
        ([0x61_0000, u64::MAX, MMAP_BASE], false),
        ([0x1000, 0x61_0000, MMAP_BASE], false),
        ([USER_END + 1, USER_END + 1, MMAP_BASE], false),
        ([KERNEL, KERNEL, MMAP_BASE], false),
        ([0x61_0000, KERNEL, MMAP_BASE], false),
        ([0x61_0000, STACK - 0x1000, MMAP_BASE], false),
        ([0x61_0000, 0x61_0000, 0], false),
        ([0x61_0000, 0x61_0000, 0x1000], false),
        ([0x61_0000, 0x61_0000, KV_BASE + 0x1000], false),
        ([0x61_0000, 0x61_0000, STACK - 0x1000], false),
        ([0x61_0000, 0x61_0000, KERNEL], false),
        ([0x61_0000, 0x61_0000, MMAP_BASE - 1], false),
        ([0x61_0000, 0x61_0000, u64::MAX], false),
    ] {
        let mut b = good.clone();
        for (i, v) in state.iter().enumerate() {
            b[HEADER + i * 8..][..8].copy_from_slice(&v.to_le_bytes());
        }
        let b = sealed(b);
        let bundled = bundle::encode(Machine::Aarch64, &[(None, b.clone())], crc32c);
        let bundled = bundle::decode(&bundled, Machine::Aarch64, crc32c);
        let read = Snapshot::from_bytes(b, Machine::Aarch64, crc32c);
        let refused = (!ok).then_some(FormatError::BadState);
        assert_eq!(read.err(), refused, "{state:x?}");
        let refused = refused.map(|e| bundle::BundleError::Member(0, e));
        assert_eq!(bundled.err(), refused, "{state:x?} in a bundle");
    }
    // Registers that would fault in the kernel when entered (spec
    // `isolation`): a kernel or non-canonical program counter.
    for pc in [USER_END, 0x0000_8000_0000_0000, 0xffff_8000_0000_0000] {
        let mut b = good.clone();
        let at = HEADER + STATE + 6 * 8; // the first thread's program counter
        b[at..at + 8].copy_from_slice(&pc.to_le_bytes());
        check(b, FormatError::BadState);
    }
}

/// On x86_64 the thread pointer goes to the FS base and the FP image to
/// `FXRSTOR`: a non-canonical base or reserved `MXCSR` bits would fault in
/// the kernel, so such a snapshot is refused.
#[test]
fn x86_64_state_that_would_fault_in_the_kernel_is_refused() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<X86_64>(&mut mem, &mut frames);
    let good = Snapshot::capture::<X86_64>(
        Machine::X86_64,
        &c,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    )
    .export(&mem, crc32c);
    assert!(Snapshot::from_bytes(good.clone(), Machine::X86_64, crc32c).is_ok());
    // The first thread's words: tls is word 39, the FP image from word 41.
    let tls = HEADER + STATE + 39 * 8;
    let mxcsr = HEADER + STATE + (41 + 3) * 8;
    for (at, value) in [
        (tls, 0x8000_0000_0000_0000u64),
        (tls, USER_END),
        (mxcsr, 1 << 16),
    ] {
        let mut b = good.clone();
        b[at..at + 8].copy_from_slice(&value.to_le_bytes());
        assert_eq!(
            Snapshot::from_bytes(sealed(b), Machine::X86_64, crc32c),
            Err(FormatError::BadState)
        );
    }
    // MXCSR_MASK (bytes 28-31), as a real FXSAVE writes it, is accepted.
    let mut b = good;
    b[mxcsr..mxcsr + 8].copy_from_slice(&(0xffbf_u64 << 32 | 0x1f80).to_le_bytes());
    assert!(Snapshot::from_bytes(sealed(b), Machine::X86_64, crc32c).is_ok());
}

/// Frames without any 2 MiB run free.
struct Fragmented(CountingFrames);

impl Frames for Fragmented {
    fn alloc(&mut self) -> Option<u64> {
        self.0.alloc()
    }
    fn alloc_large(&mut self) -> Option<u64> {
        None
    }
    fn free(&mut self, phys: u64, size: PageSize) {
        self.0.free(phys, size);
    }
    fn share(&mut self, phys: u64, size: PageSize) {
        self.0.share(phys, size);
    }
    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        self.0.is_shared(phys, size)
    }
    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        self.0.is_shared_run(phys, count)
    }
}

#[test]
fn a_large_page_comes_back_in_small_pages_without_a_large_frame() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
    let original = cell::<X86_64>(&mut mem, &mut frames);
    let mut snap = Snapshot::capture::<X86_64>(
        Machine::Aarch64,
        &original,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    assert_eq!(snap.page(2).size, PageSize::Large);
    let mut frames = Fragmented(frames);
    let pt = PageTable::<X86_64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    snap.restore_page(2, &pt, &mut mem, &mut frames).unwrap();
    let big = 0x4000_0000_0000;
    for at in [big, big + 0x1000, big + 0x1f_f000] {
        let t = pt.translate(&mem, at).unwrap();
        assert_eq!((t.size, t.flags), (PageSize::Small, RW), "{at:#x}");
    }
    let mut buf = [0u8; 8];
    rhizo_cell::memory::copy_from(&pt, &mem, 0x4000_001f_fff8, &mut buf).unwrap();
    assert_eq!(&buf, b"big page");
}

/// With frames for a part of a 2 MiB page, none of it is mapped and every
/// frame goes back, so it comes back whole once there are enough.
#[test]
fn a_large_page_without_enough_frames_is_restored_later() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
    let original = cell::<Aarch64>(&mut mem, &mut frames);
    let taken = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &original,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    let mut snap =
        Snapshot::from_bytes(taken.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    let mut frames = Fragmented(frames);
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    let before = frames.0.outstanding();
    // From none of its 512 frames and 3 tables to all but one.
    for room in [0, 1, 100, 512, 514] {
        frames.0.limit = before + room;
        let restored = snap.restore_page(2, &pt, &mut mem, &mut frames);
        assert_eq!(restored, Err(MapError::OutOfFrames), "{room} frames");
        assert!(frames.0.outstanding() <= before + 2, "only tables stay");
        for at in (0x4000_0000_0000u64..).step_by(0x1000).take(512) {
            assert!(pt.translate(&mem, at).is_none(), "{room} frames: {at:#x}");
        }
    }
    frames.0.limit = 4096;
    snap.restore_page(2, &pt, &mut mem, &mut frames).unwrap();
    let mut buf = [0u8; 8];
    rhizo_cell::memory::copy_from(&pt, &mem, 0x4000_001f_fff8, &mut buf).unwrap();
    assert_eq!(&buf, b"big page");
}

#[test]
fn restore_failure_returns_the_frame() {
    let mut snap = Snapshot::from_bytes(sample(), Machine::Aarch64, crc32c).unwrap();
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    snap.restore_page(0, &pt, &mut mem, &mut frames).unwrap();
    let before = frames.outstanding();
    assert_eq!(
        snap.restore_page(0, &pt, &mut mem, &mut frames),
        Err(MapError::AlreadyMapped(0x40_0000))
    );
    assert_eq!(frames.outstanding(), before);
}

#[test]
fn rejects_malformed_threads() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = threaded::<Aarch64>(&mut mem, &mut frames);
    let good = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    )
    .export(&mem, crc32c);
    assert!(Snapshot::from_bytes(good.clone(), Machine::Aarch64, crc32c).is_ok());
    let word = |index: usize, i: usize| HEADER + STATE + index * THREAD + i * 8;
    let with = |at: usize, v: u64| {
        let mut b = good.clone();
        b[at..at + 8].copy_from_slice(&v.to_le_bytes());
        Snapshot::from_bytes(sealed(b), Machine::Aarch64, crc32c)
    };
    let bad = |index| Err(FormatError::BadThread { index });
    assert_eq!(with(word(1, 0), 11), bad(1), "repeated identifier");
    assert_eq!(with(word(0, 0), 0), bad(0), "identifier 0");
    assert_eq!(
        with(word(2, 0), 12),
        bad(2),
        "not below the next identifier"
    );
    assert_eq!(with(word(0, 2), 4), bad(0), "unknown wait");
    assert_eq!(with(word(0, 3), 0x60_0ff9), bad(0), "misaligned futex");
    assert_eq!(
        with(word(0, 3), 0xffff_8000_0000_0000),
        bad(0),
        "kernel futex"
    );
    assert_eq!(with(word(0, 4), 0), bad(0), "empty bitset");
    assert_eq!(
        with(word(2, 2), 0),
        bad(2),
        "a runnable thread with a futex"
    );
    assert_eq!(with(word(1, 5), u64::MAX), bad(1), "a sleep without one");
    let mut none = good.clone();
    none[20..24].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        Snapshot::from_bytes(sealed(none), Machine::Aarch64, crc32c),
        bad(0),
        "no thread"
    );
    let mut many = good;
    many[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        Snapshot::from_bytes(sealed(many), Machine::Aarch64, crc32c),
        Err(FormatError::Truncated)
    );
}

/// Hostile snapshots (spec `isolation`, snapshots from outside): bytes
/// that `from_bytes` accepts, however they were made, restore into a cell
/// that reaches nothing beyond its own memory, with files and sockets whose
/// operations work.
mod hostile {
    use super::*;
    use proptest::prelude::*;
    use rhizo_net::{Addr, Family, Options, Record, Saved, Type};

    /// Kernel data, mapped in the kernel half every x86_64 cell shares.
    const KERNEL_DATA: u64 = 0xffff_8000_0000_0000;
    const SECRET: u64 = 0x5ec2_e75e_c2e7_5ec2;

    /// A snapshot holding something of every kind but 2 MiB pages (which
    /// make each case slow): two threads, code and data pages, files with a
    /// pipe, and two sockets.
    fn rich() -> Vec<u8> {
        let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
        let mut tlb = RecordingTlb::default();
        let pt = PageTable::<X86_64>::new(&mut mem, &mut || frames.alloc()).unwrap();
        for (at, flags) in [
            (0x40_0000, RX),
            (0x60_0000, RW),
            (0x60_1000, RW),
            (0x70_0000, space::WX_WRITING),
            (0x70_1000, space::WX_WRITING),
        ] {
            space::map_anonymous(&pt, &mut mem, &mut tlb, &mut frames, at, 0x1000, flags).unwrap();
        }
        assert_eq!(pt.resolve_exec(&mut mem, &mut frames, 0x70_1000), Ok(true));
        let mut wx = WxRanges::default();
        wx.add(0x70_0000, 0x80_0000).unwrap();
        rhizo_cell::memory::copy_to(&pt, &mut mem, 0x60_0ffc, b"data").unwrap();
        let mut c = Cell::new(9, pt.root(), 0x40_0123, 0x7fff_0000, 0x61_0000);
        let regs = *c.regs();
        assert_eq!(c.threads.spawn(regs, 0x60_0ff4), Some(10));
        c.threads.block(Wait::Futex {
            addr: 0x60_0ff8,
            bitset: u32::MAX,
            until: Some(2000),
        });
        c.signals = Some(super::signal_tests::busy(&[9, 10]));
        c.threads.alarm = 5000;
        let mut fs = Fs::new();
        fs.handle_fd(b"peer.1", true).unwrap();
        fs.put_file(b"/d/f", &[7; 5000]).unwrap();
        let (_, w) = fs.pipe(false, false).unwrap();
        fs.write_pipe(w, b"queued").unwrap();
        fs.socket_fd(0, false, false).unwrap();
        fs.socket_fd(1, true, false).unwrap();
        let records = [
            Record {
                family: Family::Inet,
                ty: Type::Stream,
                state: Saved::Listening(4),
                local: Some(Addr::Inet {
                    ip: [127, 0, 0, 1],
                    port: 80,
                }),
                opts: Options::default(),
                parked: None,
            },
            Record {
                family: Family::Unix,
                ty: Type::Stream,
                state: Saved::Open,
                local: Some(Addr::Unix {
                    name: 3,
                    path: b"/s".to_vec(),
                }),
                opts: Options::default(),
                parked: None,
            },
        ];
        Snapshot::capture::<X86_64>(
            Machine::X86_64,
            &c,
            &[],
            &wx,
            &fs,
            &records,
            &Handles::default(),
            0,
            &mut mem,
            &mut frames,
            unshared,
            false,
            0,
        )
        .export(&mem, crc32c)
    }

    #[test]
    fn a_rich_snapshot_decodes_as_its_bytes() {
        let snap = Snapshot::from_bytes(rich(), Machine::X86_64, crc32c).unwrap();
        assert!(snap.thread_count() > 1 && snap.pages() > 1);
        decodes_as_bytes(&snap);
    }

    /// Every field the decoders read through copied records (change
    /// `aligned-decode-aarch64`) is what reading its bytes one at a time
    /// gives: the state, each thread's words, the deadlines and every page
    /// record.
    fn decodes_as_bytes(snap: &Snapshot) {
        let b = &snap.bytes;
        let word = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        let s = snap.state();
        let state = |i: usize| word(HEADER + i * 8);
        assert_eq!(
            (s.brk_start, s.brk, s.mmap_next),
            (state(0), state(1), state(2))
        );
        assert_eq!(
            (s.quota.memory, s.quota.cpu_ns, s.cpu_ns),
            (state(4), state(5), state(6))
        );
        let limits = (s.quota.files as u64) | (s.quota.sockets as u64) << 32;
        assert_eq!(limits, state(7));
        let now = 1_000;
        for (index, t) in snap.threads(now).iter().enumerate() {
            let w = |i: usize| word(HEADER + STATE + index * THREAD + i * 8);
            assert_eq!((t.tid as u64, t.clear_tid), (w(0) & 0xffff_ffff, w(1)));
            let r = &t.regs;
            assert_eq!((r.pc, r.sp, r.tls, r.flags), (w(6), w(7), w(39), w(40)));
            assert!(r.gpr.iter().enumerate().all(|(i, &g)| g == w(8 + i)));
            assert!(r.fp.0.iter().enumerate().all(|(i, &f)| f == w(41 + i)));
        }
        for (tid, until) in snap.deadlines(now) {
            let index = (0..snap.thread_count())
                .find(|&i| word(HEADER + STATE + i * THREAD) as u32 == tid)
                .unwrap();
            let left = word(HEADER + STATE + index * THREAD + 5 * 8);
            assert_eq!(until, now.saturating_add(left));
        }
        for i in 0..snap.pages() {
            let rec = snap.records() + i * RECORD;
            let p = snap.page(i);
            assert_eq!(p.virt, word(rec));
            assert_eq!(p.size == PageSize::Large, b[rec + 16] == 1);
            assert_eq!(Some(p.flags), decode_flags(b[rec + 17]));
            if let Data::Frame(phys) = p.data {
                assert_eq!(phys, word(rec + 8));
            }
        }
    }

    /// Restores everything `snap` holds as the kernel does on resume, then
    /// checks that kernel memory and the kernel half are unchanged, that
    /// every mapping and register stays in the cell's half, that its files
    /// answer, and that every frame comes back when the cell is gone.
    fn restore_safely(snap: &mut Snapshot) {
        let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1 << 16));
        let mut next = 0x1000_0000_0000u64;
        let mut ktake = || {
            next += 0x1000;
            Some(next)
        };
        let kernel = PageTable::<X86_64>::new(&mut mem, &mut ktake).unwrap();
        let data = ktake().unwrap();
        mem.write_u64(data, SECRET);
        kernel
            .map(&mut mem, &mut ktake, KERNEL_DATA, data, PageSize::Small, RW)
            .unwrap();
        let pt = PageTable::<X86_64>::new(&mut mem, &mut || frames.alloc()).unwrap();
        pt.share_upper_half(&mut mem, &kernel);
        for i in 0..snap.pages() {
            if snap.restore_page(i, &pt, &mut mem, &mut frames).is_err() {
                break;
            }
        }
        let cell = snap.cell(5, pt.root(), 1_000);
        let wx = snap.wx();
        assert!(wx.ranges().len() <= space::MAX_WX_RANGES);
        assert!(
            wx.ranges()
                .iter()
                .all(|&(start, end)| USER_START <= start && end <= USER_END),
            "{wx:?}"
        );
        for t in cell.threads.iter() {
            assert!(t.regs.pc < USER_END && t.regs.tls < USER_END, "{t:?}");
        }
        if snap.has_signals() {
            let state = snap.signal_state(1_000);
            super::signal_tests::contained(&state.signals);
        }
        pt.for_each_lower_leaf(&mem, &mut |virt, _, size, flags| {
            assert!(
                USER_START <= virt && virt + size.bytes() <= USER_END,
                "{virt:#x}"
            );
            assert!(flags.contains(PageFlags::USER), "{virt:#x}");
            assert!(!(flags.is_writable() && flags.is_executable()), "W^X");
        });
        for addr in [0, 0x40_0000, 0x60_0fff, USER_END - 1, u64::MAX] {
            if let Some(i) = snap.find(addr) {
                let p = snap.page(i);
                assert!(p.virt <= addr && addr < p.virt + p.size.bytes());
            }
        }
        let mut files = snap.files();
        let sockets = snap.sockets();
        for h in files.sockets().collect::<Vec<_>>() {
            assert!((h as usize) < sockets.len(), "socket {h}");
        }
        let mut net = rhizo_net::Net::new();
        for r in &sockets {
            let _ = net.import(r, 0);
        }
        // Every descriptor answers (no operation panics).
        let mut buf = [0u8; 64];
        for fd in 0..32 {
            let _ = files.read(fd, &mut buf, None);
            let _ = files.write(fd, b"x", None);
            let _ = files.read_pipe(fd, 64, &mut |_| true);
            let _ = files.fstat(fd);
            let _ = files.read_dir(fd, |_| true);
            let _ = files.poll(fd, &|_| 0);
            let _ = files.close(fd);
        }
        let _ = files.getcwd();
        assert_eq!(mem.read_u64(data), SECRET, "kernel data unchanged");
        assert_eq!(pt.translate(&mem, KERNEL_DATA).unwrap().phys, data);
        space::destroy(pt, &mut mem, &mut frames);
        assert_eq!(frames.outstanding(), 0, "every frame back");
    }

    /// Up to three edits, most in the header, state, threads and page
    /// records (where a byte changes the most), and sometimes a cut; most
    /// with the checksum made right again, as a hostile file has it, so
    /// that the edits reach the checks behind it (spec `snapshots`, files).
    fn tampered() -> impl Strategy<Value = Vec<u8>> {
        let good = rich();
        let head = HEADER + STATE + 2 * THREAD + RANGE + 5 * RECORD;
        let at = prop_oneof![3 => 0..head, 1 => 0..good.len()];
        (
            prop::collection::vec((at, any::<u8>()), 1..4),
            prop::option::weighted(0.1, any::<usize>()),
            prop::bool::weighted(0.9),
        )
            .prop_map(move |(edits, keep, seal)| {
                let mut bytes = good.clone();
                for (at, b) in edits {
                    bytes[at] = b;
                }
                if let Some(k) = keep {
                    bytes.truncate(k % (bytes.len() + 1));
                }
                if seal { sealed(bytes) } else { bytes }
            })
    }

    /// `rich()` with every kind of tree state: rules, a label, a CPU set
    /// and cap, a wipe range.
    fn rich_tree() -> Vec<u8> {
        let crc = crc32c;
        let mut snap = Snapshot::from_bytes(rich(), Machine::X86_64, crc).unwrap();
        snap.set_tree(&super::busy_spec());
        let mut b = snap.export(&FakePhysicalMemory::new(), crc);
        // A wipe range too: rewrite the section with one.
        let mut t = snap.tree();
        t.wiped = vec![(0x60_0000, 0x60_1000)];
        b.truncate(snap.tree_at());
        tree::encode(&t, &mut b);
        b.extend_from_slice(&[0; CHECKSUM]);
        sealed(b)
    }

    proptest! {
        /// Edits in the tree section, sealed: refused, or a tree state
        /// that decodes to valid values, which placing under a parent
        /// without egress narrows (spec `snapshots`, loaded snapshots hold
        /// no authority).
        #[test]
        fn tampered_tree_sections_are_refused_or_contained(
            edits in prop::collection::vec((0usize..400, any::<u8>()), 1..4),
        ) {
            let mut bytes = rich_tree();
            let tail = bytes.len() - CHECKSUM;
            for (at, b) in edits {
                let at = tail - 1 - at % (tail.min(400));
                bytes[at] = b;
            }
            if let Ok(mut snap) = Snapshot::from_bytes(sealed(bytes), Machine::X86_64, crc32c) {
                let t = snap.tree();
                prop_assert!(tree::decode(&snap.bytes[snap.tree_at() + 8..]).is_some());
                prop_assert!((1..=10_000).contains(&t.spec.weight));
                let most = rhizo_cap::Limits { memory: 1 << 20, cpu_ns: 5, sockets: 2, cells: 1 };
                let placed = snap.placed(&rhizo_cap::Egress::None, &rhizo_cap::Egress::None, &rhizo_cap::modules::Policy::EMPTY, most).unwrap();
                prop_assert_eq!(&placed.egress, &rhizo_cap::Egress::None);
                prop_assert_eq!(placed.ceiling, Some(rhizo_cap::Egress::None));
                prop_assert!(placed.limits.memory <= 1 << 20 && placed.limits.cells <= 1);
                prop_assert_eq!(placed.cpus, 0);
                restore_safely(&mut snap);
            }
        }

        #[test]
        fn tampered_snapshots_are_refused_or_contained(bytes in tampered()) {
            if let Ok(mut snap) = Snapshot::from_bytes(bytes, Machine::X86_64, crc32c) {
                decodes_as_bytes(&snap);
                restore_safely(&mut snap);
            }
        }

        #[test]
        fn random_bytes_are_refused_or_contained(
            mut bytes in prop::collection::vec(any::<u8>(), 0..2048),
            pages in 0u32..4,
            threads in 1u32..3,
            version in prop_oneof![Just(VERSION), Just(PREVIOUS)],
        ) {
            // A valid header and checksum, so the rest is what gets tested
            // (a version-11 one through the upgrade).
            if bytes.len() >= HEADER {
                bytes[..8].copy_from_slice(MAGIC);
                bytes[8..12].copy_from_slice(&version.to_le_bytes());
                bytes[12..14].copy_from_slice(&(Machine::X86_64 as u16).to_le_bytes());
                bytes[16..20].copy_from_slice(&pages.to_le_bytes());
                bytes[20..24].copy_from_slice(&threads.to_le_bytes());
            }
            if let Ok(mut snap) = Snapshot::from_bytes(sealed(bytes), Machine::X86_64, crc32c) {
                decodes_as_bytes(&snap);
                restore_safely(&mut snap);
            }
        }
    }
}

thread_local! {
    /// Frames the snapshots of [`shared`] gave back.
    static RELEASED: std::cell::RefCell<Vec<(u64, PageSize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn release(phys: u64, size: PageSize, _: Option<&Meter>) {
    RELEASED.with(|r| r.borrow_mut().push((phys, size)));
}

/// A fork of a template that wrote one page: its snapshot refers to the
/// two pages it still shares, copies the third, keeps them as they were
/// when the template writes them, and exports them in full.
fn shared<F: EntryFormat>() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let template = cell::<F>(&mut mem, &mut frames);
    let tpt = PageTable::<F>::from_root(template.root);
    let fork = tpt.fork_lower_half(&mut mem, &mut frames).unwrap();
    /// Writes like a cell, resolving copy-on-write first.
    fn write<F: EntryFormat>(
        mem: &mut FakePhysicalMemory,
        frames: &mut CountingFrames,
        pt: &PageTable<F>,
        at: u64,
        data: &[u8],
    ) {
        let resolved = pt.resolve_write(mem, frames, &mut RecordingTlb::default(), at);
        assert_eq!(resolved, Ok(true));
        rhizo_cell::memory::copy_to(pt, mem, at, data).unwrap();
    }
    write(&mut mem, &mut frames, &fork, 0x60_0ffc, b"kid!");
    let child = Cell {
        root: fork.root(),
        ..template
    };
    let mut snap = Snapshot::capture::<F>(
        Machine::Aarch64,
        &child,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        release,
        false,
        0,
    );
    let kinds: Vec<bool> = (0..3)
        .map(|i| matches!(snap.page(i).data, Data::Frame(_)))
        .collect();
    assert_eq!(kinds, [true, false, true], "code and 2 MiB page shared");
    assert_eq!(snap.shared_bytes(), 0x1000 + (2 << 20));
    assert!(
        snap.heap_bytes() < 3 * 0x1000,
        "{} bytes",
        snap.heap_bytes()
    );
    space::destroy(fork, &mut mem, &mut frames);
    // The template writes a page the snapshot refers to: it gets a copy.
    write(&mut mem, &mut frames, &tpt, 0x4000_001f_fff8, b"template");

    let check = |snap: &mut Snapshot, mem: &mut FakePhysicalMemory, frames: &mut CountingFrames| {
        let pt = PageTable::<F>::new(mem, &mut || frames.alloc()).unwrap();
        for i in 0..snap.pages() {
            snap.restore_page(i, &pt, mem, frames).unwrap();
        }
        let mut buf = [0u8; 8];
        rhizo_cell::memory::copy_from(&pt, mem, 0x4000_001f_fff8, &mut buf).unwrap();
        assert_eq!(&buf, b"big page");
        rhizo_cell::memory::copy_from(&pt, mem, 0x60_0ffc, &mut buf[..4]).unwrap();
        assert_eq!(&buf[..4], b"kid!");
        assert_eq!(pt.translate(mem, 0x40_0000).unwrap().flags, RX);
        pt
    };
    let resumed = check(&mut snap, &mut mem, &mut frames);
    let big = resumed.translate(&mem, 0x4000_0000_0000).unwrap();
    assert_eq!(snap.page(2).data, Data::Frame(big.phys), "shared again");
    assert!(!big.flags.is_writable(), "copy-on-write");
    write(
        &mut mem,
        &mut frames,
        &resumed,
        0x4000_0000_0000,
        b"resumed!",
    );
    let mut back =
        Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    assert_eq!(back.shared_bytes(), 0, "an export stands alone");
    assert!(
        RELEASED.with(|r| r.borrow().is_empty()),
        "the export keeps them"
    );
    drop(snap);
    let imported = check(&mut back, &mut mem, &mut frames);
    let released = RELEASED.with(|r| r.take());
    assert_eq!(released.len(), 2, "dropped, it gave both references back");
    for (phys, size) in released {
        frames.free(phys, size);
    }
    for pt in [resumed, imported, tpt] {
        space::destroy(pt, &mut mem, &mut frames);
    }
    assert_eq!(frames.outstanding(), 0, "every frame back");
}

#[test]
fn shared_pages_are_referred_to_aarch64() {
    shared::<Aarch64>();
}

#[test]
fn shared_pages_are_referred_to_x86_64() {
    shared::<X86_64>();
}

/// Design D21 of `add-cell-hierarchy`: a snapshot remembers its cell's
/// domain, and moved to another domain it keeps referring only to the
/// frames it is told to (public ones): the others' contents are copied
/// into it, their references given back, and it restores and exports the
/// same bytes as before, sharing no frame but the kept one.
fn frames_stay_in_the_domain<F: EntryFormat>() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let template = cell::<F>(&mut mem, &mut frames);
    let tpt = PageTable::<F>::from_root(template.root);
    let code = tpt.translate(&mem, 0x40_0000).unwrap().phys;
    let fork = tpt.fork_lower_half(&mut mem, &mut frames).unwrap();
    let child = Cell {
        root: fork.root(),
        domain: 5,
        ..template
    };
    let mut snap = Snapshot::capture::<F>(
        Machine::Aarch64,
        &child,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        release,
        false,
        0,
    );
    space::destroy(fork, &mut mem, &mut frames);
    assert_eq!(snap.domain(), 5);
    assert_eq!(snap.shared_bytes(), 2 * 0x1000 + (2 << 20), "all shared");
    let (exported, tree) = (snap.export(&mem, crc32c), snap.tree());
    snap.move_to(9, &mem, &mut |phys, _| phys == code);
    assert_eq!(snap.domain(), 9);
    assert_eq!(snap.tree(), tree, "its tree section found again");
    assert_eq!(snap.shared_bytes(), 0x1000, "only the kept frame");
    assert!(snap.refers());
    assert_eq!(snap.page(0).data, Data::Frame(code));
    let released = RELEASED.with(|r| r.take());
    assert_eq!(released.len(), 2, "the data and 2 MiB pages given back");
    assert!(released.iter().all(|&(phys, _)| phys != code));
    for (phys, size) in released {
        frames.free(phys, size);
    }
    assert_eq!(snap.export(&mem, crc32c), exported, "the same bytes");
    // The template writes every page: the snapshot's are its own now.
    for at in [0x60_0ffc, 0x4000_001f_fff8] {
        let resolved = tpt.resolve_write(&mut mem, &mut frames, &mut RecordingTlb::default(), at);
        assert_eq!(resolved, Ok(true), "the template's pages are its own");
        rhizo_cell::memory::copy_to(&tpt, &mut mem, at, b"tmpl").unwrap();
    }
    let pt = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
    for i in 0..snap.pages() {
        snap.restore_page(i, &pt, &mut mem, &mut frames).unwrap();
    }
    let mut buf = [0u8; 8];
    rhizo_cell::memory::copy_from(&pt, &mem, 0x4000_001f_fff8, &mut buf).unwrap();
    assert_eq!(&buf, b"big page");
    rhizo_cell::memory::copy_from(&pt, &mem, 0x60_0ffc, &mut buf[..4]).unwrap();
    assert_eq!(&buf[..4], b"data");
    let restored = pt.translate(&mem, 0x40_0000).unwrap().phys;
    assert_eq!(restored, code, "the kept frame is shared");
    for at in [0x60_0000, 0x4000_0000_0000] {
        let phys = pt.translate(&mem, at).unwrap().phys;
        assert_ne!(phys, tpt.translate(&mem, at).unwrap().phys, "{at:#x}");
    }
    drop(snap);
    let released = RELEASED.with(|r| r.take());
    assert_eq!(
        released,
        [(code, PageSize::Small)],
        "the one reference left"
    );
    frames.free(code, PageSize::Small);
    // From bytes: no domain and no frame, and nothing to move.
    let mut loaded = Snapshot::from_bytes(exported, Machine::Aarch64, crc32c).unwrap();
    assert!(loaded.domain() == 0 && !loaded.refers());
    loaded.move_to(3, &mem, &mut |_, _| unreachable!("no frame"));
    assert_eq!((loaded.domain(), loaded.shared_bytes()), (3, 0));
    for pt in [pt, tpt] {
        space::destroy(pt, &mut mem, &mut frames);
    }
    assert_eq!(frames.outstanding(), 0, "every frame back");
}

#[test]
fn frames_stay_in_the_domain_aarch64() {
    frames_stay_in_the_domain::<Aarch64>();
}

#[test]
fn frames_stay_in_the_domain_x86_64() {
    frames_stay_in_the_domain::<X86_64>();
}

#[test]
fn records_that_refer_to_frames_are_refused() {
    // A file whose record claims a physical address (`REFERS`, change
    // `add-shared-snapshots`), its checksum right: no frame is ever taken.
    let mut b = sample();
    b[HEADER + STATE + THREAD + REFERS] = 1;
    assert_eq!(
        Snapshot::from_bytes(sealed(b), Machine::Aarch64, crc32c),
        Err(FormatError::BadPage { index: 0 })
    );
}

/// A thread waiting on descriptors, and one woken that has yet to make its
/// call again, keep the time their call had left (design D5 of
/// `snapshots-on-disk`): resumed later, the call ends that much later, not
/// a whole timeout later.
#[test]
fn waits_on_descriptors_keep_their_time_left() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let mut c = cell::<X86_64>(&mut mem, &mut frames);
    let regs = *c.regs();
    let first = c.threads.current().tid;
    let woken = c.threads.spawn(regs, 0).unwrap();
    let forever = c.threads.spawn(regs, 0).unwrap();
    c.threads.get_mut(first).unwrap().wait = Wait::Io { until: Some(1500) };
    c.threads.get_mut(forever).unwrap().wait = Wait::Io { until: None };
    let kept = [(woken, 1800), (first, 1500)];
    let snap = Snapshot::capture::<X86_64>(
        Machine::X86_64,
        &c,
        &kept,
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        1000,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    let snap = Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::X86_64, crc32c).unwrap();
    let threads = snap.threads(5000);
    let wait = |tid| threads.get(tid).unwrap().wait;
    assert_eq!(wait(first), Wait::Io { until: Some(5500) });
    assert_eq!(wait(woken), Wait::Ready);
    assert_eq!(wait(forever), Wait::Io { until: None });
    let mut deadlines = snap.deadlines(5000);
    deadlines.sort();
    assert_eq!(deadlines, [(first, 5500), (woken, 5800)]);
}

#[test]
fn the_checksum_is_crc32c() {
    // The check value of CRC-32C (RFC 3720, appendix B.4).
    assert_eq!(crc32c(b"123456789"), 0xe306_9283);
    assert_eq!(crc32c(b""), 0);
    // Eight bytes at a time, the same as one at a time (RFC 3720, B.4: 32
    // bytes of zeros, of ones, and counting up).
    assert_eq!(crc32c(&[0; 32]), 0x8a91_36aa);
    assert_eq!(crc32c(&[0xff; 32]), 0x62a8_ab43);
    let up: Vec<u8> = (0..32).collect();
    assert_eq!(crc32c(&up), 0x46dd_794e);
}

/// CRC-32C one bit at a time, straight from its definition.
fn crc32c_bitwise(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |c, &b| {
        (0..8).fold(c ^ u32::from(b), |c, _| {
            (c >> 1) ^ (0x82f6_3b78 & (c & 1).wrapping_neg())
        })
    })
}

proptest::proptest! {
    /// The table form equals the definition for any contents, length and
    /// alignment: the reference the kernel's CRC instructions are tested
    /// against (change `fast-mem-primitives`).
    #[test]
    fn the_table_checksum_equals_the_definition(
        bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..600),
        skip in 0usize..8,
    ) {
        let bytes = &bytes[skip.min(bytes.len())..];
        proptest::prop_assert_eq!(crc32c(bytes), crc32c_bitwise(bytes));
    }
}

#[test]
fn the_checksum_function_passed_in_is_the_one_used() {
    let sealed_by_other: Crc32c = |b| !crc32c(b);
    let bytes = Snapshot::from_bytes(sample(), Machine::Aarch64, crc32c)
        .unwrap()
        .export(&FakePhysicalMemory::new(), sealed_by_other);
    assert!(Snapshot::from_bytes(bytes.clone(), Machine::Aarch64, sealed_by_other).is_ok());
    assert_eq!(
        Snapshot::from_bytes(bytes, Machine::Aarch64, crc32c).err(),
        Some(FormatError::Checksum)
    );
}

#[test]
fn quotas_from_outside_are_capped() {
    use rhizo_cell::quota::Quota;
    // `sample` has 32 MiB, 7 ms of CPU, 64 descriptors and 3 sockets.
    let mut snap = Snapshot::from_bytes(sample(), Machine::Aarch64, crc32c).unwrap();
    snap.cap_quota(Quota::DEFAULT);
    assert_eq!(snap.state().quota.sockets, 3, "lower ones stay");
    snap.cap_quota(Quota {
        memory: 1 << 20,
        cpu_ns: 5,
        files: 8,
        sockets: 2,
    });
    let q = snap.state().quota;
    assert_eq!((q.memory, q.cpu_ns, q.files, q.sockets), (1 << 20, 5, 8, 2));
    assert_eq!(snap.state().cpu_ns, 1234, "the time used stays");
    // Set outright, as before a placement under a parent.
    snap.set_quota(Quota::DEFAULT);
    assert_eq!(snap.state().quota, Quota::DEFAULT);
    assert_eq!(snap.state().cpu_ns, 1234, "the time used stays");
}

/// A snapshot keeps the cell's copy generation, whether it may hold a
/// secret, and its wipe ranges (design D22 of `add-cell-hierarchy`), in
/// the kernel and in its exported bytes (format version 11).
#[test]
fn copy_state_travels_with_the_snapshot() {
    let mut mem = FakePhysicalMemory::new();
    let mut frames = CountingFrames::new(4096);
    let mut c = cell::<Aarch64>(&mut mem, &mut frames);
    c.generation = 4;
    c.exposed = true;
    let mut wx = WxRanges::default();
    wx.add(0x90_0000, 0x90_2000).unwrap();
    wx.wipe(0x60_0000, 0x60_1000).unwrap();
    let mut snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &wx,
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    assert_eq!(snap.wx(), wx);
    let restored = snap.cell(9, 0, 0);
    assert_eq!((restored.generation, restored.exposed), (4, true));
    // Its wiped page is held as zeros, the rest as they were.
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    for i in 0..snap.pages() {
        snap.restore_page(i, &pt, &mut mem, &mut frames).unwrap();
    }
    let mut buf = [0xffu8; 4];
    rhizo_cell::memory::copy_from(&pt, &mem, 0x60_0ffc, &mut buf).unwrap();
    assert_eq!(buf, [0; 4], "wiped");
    rhizo_cell::memory::copy_from(&pt, &mem, 0x4000_001f_fff8, &mut buf).unwrap();
    assert_eq!(&buf, b"big ");
    // Format version 11 holds them (task 1.10 of `add-cell-hierarchy`): a
    // snapshot read from bytes has them too.
    let loaded = Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    assert_eq!(loaded, snap, "the same bytes");
    assert_eq!(loaded.wx(), wx);
    let restored = loaded.cell(9, 0, 0);
    assert_eq!((restored.generation, restored.exposed), (4, true));
}

/// A tree state with something in every field: limits, `promote`, egress
/// rules, a ceiling of `full`, a label, CPU weight, cap and set.
fn busy_spec() -> rhizo_cap::Spec {
    use rhizo_cap::{Egress, Label, Limits, OnParentEnd, Proto, Rule, Spec};
    let rules = [
        Rule::new(Proto::Tcp, [140, 82, 112, 0], 20, 443, 443).unwrap(),
        Rule::new(Proto::Any, [10, 0, 2, 2], 32, 11434, 11434).unwrap(),
    ];
    Spec {
        limits: Limits {
            memory: 16 << 20,
            cpu_ns: 9_000_000,
            sockets: 12,
            cells: 3,
        },
        on_parent_end: OnParentEnd::Promote,
        procs: false,
        egress: Egress::rules(&rules).unwrap(),
        ceiling: Some(Egress::Full),
        label: Label::new(b"tools.v1").unwrap(),
        weight: 250,
        cpu_max: 1500,
        cpus: 0b1100,
        modules: rhizo_cap::modules::Policy::EMPTY,
        modules_spent: 0,
    }
}

/// Spec `snapshots`, "Tree state in snapshots": a snapshot holds the
/// cell's limits, budget mode, policy for when its parent ends, egress and
/// ceiling, label, CPU weight, cap and set, number in its domain, copy
/// generation, sticky bit and wipe ranges, through export and from_bytes,
/// with one encoding.
#[test]
fn tree_state_round_trip() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let mut c = cell::<Aarch64>(&mut mem, &mut frames);
    (c.pid, c.generation, c.exposed) = (7, 3, true);
    let mut wx = WxRanges::default();
    wx.wipe(0x60_0000, 0x60_1000).unwrap();
    let mut snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &wx,
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    let defaults = snap.tree();
    assert_eq!(
        defaults.spec.egress,
        rhizo_cap::Egress::None,
        "none until set"
    );
    assert_eq!(defaults.spec.limits.memory, 32 << 20, "the quota's");
    let spec = busy_spec();
    snap.set_tree(&spec);
    let exported = snap.export(&mem, crc32c);
    assert_eq!(exported, snap.export(&mem, crc32c), "deterministic");
    let loaded = Snapshot::from_bytes(exported, Machine::Aarch64, crc32c).unwrap();
    let t = loaded.tree();
    assert_eq!(t.spec, spec);
    assert_eq!((t.pid, t.generation, t.exposed), (7, 3, true));
    assert_eq!(t.wiped, [(0x60_0000, 0x60_1000)]);
    assert_eq!(loaded.wx(), wx);
    let restored = loaded.cell(40, 0, 0);
    assert_eq!((restored.pid, restored.generation), (7, 3));
    // Setting the same state again changes no byte.
    let mut again =
        Snapshot::from_bytes(loaded.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    again.set_tree(&spec);
    assert_eq!(again, loaded);
}

/// Recording a node's largest policies (egress and ceiling) and label in
/// a snapshot (`set_tree`, once a cell is suspended) rewrites its tree
/// section in place: the buffer that holds its pages is not grown, which
/// would copy them all and leave the kernel heap holding the snapshot
/// twice (a Node.js cell with an egress rule then ran out of memory on
/// export). The largest module policy (version 14), which few cells have
/// and which every snapshot keeping room for cost too much memory, grows
/// it by exactly what it needs, never to twice its size.
#[test]
fn the_largest_tree_section_is_written_in_place() {
    use rhizo_cap::limits::{LABEL_MAX, MODULE_ENTRIES_MAX, RULES_MAX};
    use rhizo_cap::modules::{Approver, Budget, Caps, Entry, Policy};
    use rhizo_cap::{Egress, Label, Proto, Rule};
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    let mut wx = WxRanges::default();
    for i in 0..space::MAX_WX_RANGES as u64 {
        wx.wipe(0x60_0000 + i * 0x2000, 0x60_1000 + i * 0x2000)
            .unwrap();
    }
    let mut snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &wx,
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    let rules = |port: u16| -> Vec<Rule> {
        (0..RULES_MAX as u8)
            .map(|i| Rule::new(Proto::Tcp, [10, 1, i, 0], 32, port, port).unwrap())
            .collect()
    };
    // The most entries, each with the longest module and version labels.
    let long = |c: u8, i: usize| {
        let mut b = [c; LABEL_MAX];
        (b[0], b[1]) = (b'a' + (i % 26) as u8, b'a' + (i / 26) as u8);
        Label::new(&b).unwrap()
    };
    let entries: Vec<Entry> = (0..MODULE_ENTRIES_MAX)
        .map(|i| Entry {
            module: long(b'm', i),
            version: long(b'1', i),
            caps: Caps::NONE,
            ask: true,
            egress_granted: false,
            unsigned: false,
        })
        .collect();
    let budget = Budget {
        children: 1,
        ..Budget::ZERO
    };
    let without = rhizo_cap::Spec {
        egress: Egress::rules(&rules(80)).unwrap(),
        ceiling: Some(Egress::rules(&rules(81)).unwrap()),
        label: Label::new(&[b'a'; LABEL_MAX]).unwrap(),
        ..rhizo_cap::Spec::default()
    };
    let at = snap.bytes.as_ptr();
    snap.set_tree(&without);
    assert_eq!(snap.bytes.as_ptr(), at, "rewritten in place");
    assert_eq!(snap.bytes.len() - snap.tree_at(), tree::ROOM);
    let spec = rhizo_cap::Spec {
        modules: Policy::new(budget, Approver::Parent, &entries).unwrap(),
        ..without
    };
    snap.set_tree(&spec);
    assert_eq!(snap.bytes.len() - snap.tree_at(), tree::SECTION_MAX);
    assert_eq!(snap.bytes.capacity(), snap.bytes.len(), "grown exactly");
    let loaded = Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    assert_eq!(loaded.tree().spec, spec);
}

/// Spec `snapshots`, "Forged authority": a file changed to claim egress
/// `full`, a 4 GiB limit and a CPU set, loaded under a parent with egress
/// `none` and a 16 MiB budget, gets egress `none`, limits within the
/// budget and no CPU set; a tree section that does not decode is refused.
#[test]
fn forged_tree_state_is_capped() {
    use rhizo_cap::{Egress, Limits};
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    let mut snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    snap.set_tree(&rhizo_cap::Spec {
        limits: Limits {
            memory: 4 << 30,
            cpu_ns: u64::MAX,
            sockets: u32::MAX,
            cells: u32::MAX,
        },
        egress: Egress::Full,
        ceiling: Some(Egress::Full),
        cpus: u64::MAX,
        ..busy_spec()
    });
    let bytes = snap.export(&mem, crc32c);
    let loaded = Snapshot::from_bytes(bytes, Machine::Aarch64, crc32c).unwrap();
    let most = Limits {
        memory: 16 << 20,
        cpu_ns: 1_000_000,
        sockets: 8,
        cells: 0,
    };
    let placed = loaded
        .placed(
            &Egress::None,
            &Egress::None,
            &rhizo_cap::modules::Policy::EMPTY,
            most,
        )
        .unwrap();
    assert_eq!(placed.egress, Egress::None);
    assert_eq!(placed.ceiling, Some(Egress::None));
    assert_eq!(placed.limits, most);
    assert_eq!(placed.cpus, 0);
    // Malformed sections: each edit, sealed again, is refused. The section
    // of `busy_spec()` holds two rules and an 8-byte label.
    snap.set_tree(&busy_spec());
    let bytes = snap.export(&mem, crc32c);
    assert!(Snapshot::from_bytes(bytes.clone(), Machine::Aarch64, crc32c).is_ok());
    let tree_at = bytes.len() - CHECKSUM - (8 + tree::FIXED + 2 * 12 + 8 + tree::IDS + tree::CPU);
    let fixed = tree_at + 8;
    for (at, value) in [
        (fixed + 50, 1),     // a budget mode other than reserved
        (fixed + 51, 2),     // on_parent_end
        (fixed + 52, 2),     // the sticky bit
        (fixed + 48, 0),     // CPU weight 0
        (fixed + 56, 3),     // an egress kind
        (fixed + 57, 0),     // rules, but none
        (fixed + 60, 1),     // reserved bytes
        (fixed + 64, 9),     // a rule's protocol
        (fixed + 65, 33),    // a prefix over 32
        (fixed + 64 + 9, 1), // a bit past the prefix (140.82.112.1/20)
        (fixed + 88, b' '),  // a label byte
        (tree_at, 1),        // the section's length
    ] {
        let mut b = bytes.clone();
        b[at] = value;
        let r = Snapshot::from_bytes(sealed(b), Machine::Aarch64, crc32c);
        assert!(
            matches!(r, Err(FormatError::BadTree | FormatError::Truncated)),
            "byte {} = {value}: {:?}",
            at - fixed,
            r.map(|s| s.tree())
        );
    }
}

/// Spec `snapshots`, "A version-10 file" (design D20): a file a version-10
/// kernel saved, recorded in `tests/data`, is upgraded a version at a
/// time to the same bytes every time, which load; read directly it is
/// refused, being older than the previous version (version 12 made the
/// kernel read 11 and 12 only, D20). Its cell keeps its pages, files and
/// quotas, and gets egress `none`, no CPU set, an unknown number and
/// generation, the sticky bit and no handle. Other versions are refused by
/// name.
#[test]
fn version_10_file_upgrades() {
    let v10 = include_bytes!("../tests/data/version-10.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v10[8..12].try_into().unwrap()), OLDEST);
    let upgraded = upgrade(v10.clone(), crc32c).unwrap();
    assert_eq!(
        upgraded,
        upgrade(v10.clone(), crc32c).unwrap(),
        "deterministic"
    );
    assert_eq!(
        upgrade(upgraded.clone(), crc32c).unwrap(),
        upgraded,
        "current stays"
    );
    assert_eq!(
        u32::from_le_bytes(upgraded[8..12].try_into().unwrap()),
        VERSION
    );
    assert_eq!(
        Snapshot::from_bytes(v10.clone(), Machine::Aarch64, crc32c),
        Err(FormatError::Version(OLDEST)),
        "older than the previous version: through `rhizo snapshot upgrade`"
    );
    assert_eq!(upgrade_file(v10.clone(), crc32c), Ok(upgraded.clone()));
    let via = Snapshot::from_bytes(upgraded, Machine::Aarch64, crc32c).unwrap();
    assert!(!via.has_handles() && via.handles().is_empty(), "no handle");
    let t = via.tree();
    assert_eq!(t.spec.egress, rhizo_cap::Egress::None);
    assert_eq!(t.spec.ceiling, Some(rhizo_cap::Egress::None));
    assert_eq!(
        (t.spec.cpus, t.pid, t.generation, t.exposed),
        (0, 0, UNKNOWN_GENERATION, true)
    );
    assert_eq!((t.spec.limits.memory, t.spec.limits.sockets), (32 << 20, 3));
    assert_eq!(via.state().quota.files, 64);
    assert_eq!(via.pages(), 2);
    let size = via.files().stat(None, b"/note").unwrap().size;
    assert_eq!(size, b"kept across versions".len() as u64);
    // A damaged version-10 file is refused before conversion.
    let mut bad = v10.clone();
    bad[100] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
    for version in [OLDEST - 1, VERSION + 1] {
        let mut b = v10.clone();
        b[8..12].copy_from_slice(&version.to_le_bytes());
        assert_eq!(
            upgrade(b.clone(), crc32c),
            Err(FormatError::Version(version))
        );
        assert_eq!(
            Snapshot::from_bytes(sealed(b), Machine::Aarch64, crc32c),
            Err(FormatError::Version(version))
        );
    }
}

/// Captures `cell` as a suspend does: the cell ends right after, so its
/// frames pass to the snapshot (design D2 of `incremental-suspend`).
fn suspend<F: EntryFormat>(
    cell: &Cell,
    mem: &mut FakePhysicalMemory,
    frames: &mut CountingFrames,
) -> Snapshot {
    let snap = Snapshot::capture::<F>(
        Machine::Aarch64,
        cell,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        mem,
        frames,
        release,
        true,
        0,
    );
    space::destroy(PageTable::<F>::from_root(cell.root), mem, frames);
    snap
}

/// Design D2 and D3 of `incremental-suspend`: a suspend refers to every
/// page instead of copying it, and a resume gives each frame back mapped
/// as it was, the frames the cell had, written in place, every one back
/// once the resumed cell ends.
fn frames_move_both_ways<F: EntryFormat>() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<F>(&mut mem, &mut frames);
    let pt = PageTable::<F>::from_root(c.root);
    let held: Vec<u64> = [0x40_0000, 0x60_0000, 0x4000_0000_0000]
        .map(|at| pt.translate(&mem, at).unwrap().phys)
        .into();
    let mut snap = suspend::<F>(&c, &mut mem, &mut frames);
    assert_eq!(snap.shared_bytes(), 2 * 0x1000 + (2 << 20), "every page");
    assert!(snap.heap_bytes() < 0x1000, "{} bytes", snap.heap_bytes());
    assert_eq!(
        snap.held_bytes(),
        snap.heap_bytes() as u64 + snap.shared_bytes()
    );
    assert_eq!(
        frames.outstanding(),
        3,
        "the snapshot holds its pages alone"
    );
    // Exported, it stands alone, with the same contents.
    let mut back =
        Snapshot::from_bytes(snap.export(&mem, crc32c), Machine::Aarch64, crc32c).unwrap();
    assert_eq!(back.shared_bytes(), 0);
    let pt = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
    for i in 0..back.pages() {
        back.restore_page(i, &pt, &mut mem, &mut frames).unwrap();
    }
    let mut buf = [0u8; 8];
    rhizo_cell::memory::copy_from(&pt, &mem, 0x4000_001f_fff8, &mut buf).unwrap();
    assert_eq!(&buf, b"big page");
    space::destroy(pt, &mut mem, &mut frames);
    // Resumed: the same frames, with their permissions.
    snap.give_back();
    let pt = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
    for i in 0..snap.pages() {
        snap.restore_page(i, &pt, &mut mem, &mut frames).unwrap();
    }
    for (at, phys) in [0x40_0000, 0x60_0000, 0x4000_0000_0000]
        .into_iter()
        .zip(held)
    {
        let t = pt.translate(&mem, at).unwrap();
        assert_eq!(t.phys, phys, "{at:#x} given back");
        assert_eq!(t.flags.is_writable(), at != 0x40_0000, "{at:#x}");
    }
    rhizo_cell::memory::copy_to(&pt, &mut mem, 0x4000_001f_fff8, b"written!").unwrap();
    drop(snap);
    assert!(
        RELEASED.with(|r| r.take()).is_empty(),
        "nothing left to give"
    );
    space::destroy(pt, &mut mem, &mut frames);
    assert_eq!(frames.outstanding(), 0, "every frame back");
}

#[test]
fn frames_move_both_ways_aarch64() {
    frames_move_both_ways::<Aarch64>();
}

#[test]
fn frames_move_both_ways_x86_64() {
    frames_move_both_ways::<X86_64>();
}

/// The coordinator's requirement on D3 of `incremental-suspend`: a frame
/// another holder shares when the cell resumes (here a copy made from the
/// snapshot) comes back copy-on-write, so the resumed cell's write never
/// reaches the copy; a frame no one else holds is given back.
fn shared_after_the_suspend<F: EntryFormat>() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<F>(&mut mem, &mut frames);
    let mut snap = suspend::<F>(&c, &mut mem, &mut frames);
    // A copy of the 2 MiB page only.
    let copy = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
    snap.restore_page(2, &copy, &mut mem, &mut frames).unwrap();
    snap.give_back();
    let pt = PageTable::<F>::new(&mut mem, &mut || frames.alloc()).unwrap();
    for i in 0..snap.pages() {
        snap.restore_page(i, &pt, &mut mem, &mut frames).unwrap();
    }
    let big = pt.translate(&mem, 0x4000_0000_0000).unwrap();
    assert!(!big.flags.is_writable(), "shared: copy-on-write");
    assert!(
        pt.translate(&mem, 0x60_0000).unwrap().flags.is_writable(),
        "given back"
    );
    let at = 0x4000_001f_fff8;
    let resolved = pt.resolve_write(&mut mem, &mut frames, &mut RecordingTlb::default(), at);
    assert_eq!(resolved, Ok(true));
    rhizo_cell::memory::copy_to(&pt, &mut mem, at, b"resumed!").unwrap();
    let mut buf = [0u8; 8];
    rhizo_cell::memory::copy_from(&copy, &mem, at, &mut buf).unwrap();
    assert_eq!(&buf, b"big page", "the copy does not see the write");
    rhizo_cell::memory::copy_from(&pt, &mem, at, &mut buf).unwrap();
    assert_eq!(&buf, b"resumed!");
    drop(snap);
    for (phys, size) in RELEASED.with(|r| r.take()) {
        frames.free(phys, size);
    }
    for pt in [pt, copy] {
        space::destroy(pt, &mut mem, &mut frames);
    }
    assert_eq!(frames.outstanding(), 0, "every frame back");
}

#[test]
fn shared_after_the_suspend_aarch64() {
    shared_after_the_suspend::<Aarch64>();
}

#[test]
fn shared_after_the_suspend_x86_64() {
    shared_after_the_suspend::<X86_64>();
}

/// Design D2 of `incremental-suspend`: a suspend still copies the pages of
/// its wipe ranges, as zeros, and a frame whose count is full; a capture
/// of a cell that stays (a template) copies the pages it holds alone.
#[test]
fn what_a_suspend_still_copies() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    let mut wx = WxRanges::default();
    wx.wipe(0x60_0000, 0x60_1000).unwrap();
    frames.max_refs = 1; // every count full: nothing can be referred to
    let full = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        true,
        0,
    );
    assert_eq!(full.shared_bytes(), 0, "counts full: copied");
    frames.max_refs = u32::MAX;
    let stays = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    assert_eq!(stays.shared_bytes(), 0, "a template's own pages copied");
    let mut wiped = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &wx,
        &Fs::new(),
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        release,
        true,
        0,
    );
    assert_eq!(
        wiped.shared_bytes(),
        0x1000 + (2 << 20),
        "all but the wiped page"
    );
    space::destroy(
        PageTable::<Aarch64>::from_root(c.root),
        &mut mem,
        &mut frames,
    );
    wiped.give_back();
    let pt = PageTable::<Aarch64>::new(&mut mem, &mut || frames.alloc()).unwrap();
    for i in 0..wiped.pages() {
        wiped.restore_page(i, &pt, &mut mem, &mut frames).unwrap();
    }
    let mut buf = [0xffu8; 4];
    rhizo_cell::memory::copy_from(&pt, &mem, 0x60_0ffc, &mut buf).unwrap();
    assert_eq!(buf, [0; 4], "wiped");
    drop((full, stays, wiped));
    space::destroy(pt, &mut mem, &mut frames);
    assert_eq!(frames.outstanding(), 0, "every frame back");
}

/// The AArch64 return page of signal handlers, at `USER_END`, is the
/// kernel's: a snapshot leaves it out, and decodes (design D5 of
/// `add-signals`).
#[test]
fn signals_return_page_is_not_captured() {
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let cell = cell::<Aarch64>(&mut mem, &mut frames);
    let capture = |mem: &mut FakePhysicalMemory, frames: &mut CountingFrames| {
        Snapshot::capture::<Aarch64>(
            Machine::Aarch64,
            &cell,
            &[],
            &WxRanges::default(),
            &Fs::new(),
            &[],
            &Handles::default(),
            1000,
            mem,
            frames,
            unshared,
            false,
            0,
        )
    };
    let without = capture(&mut mem, &mut frames);
    let pt = PageTable::<Aarch64>::from_root(cell.root);
    let page = frames.alloc().unwrap();
    pt.map(
        &mut mem,
        &mut || frames.alloc(),
        USER_END,
        page,
        PageSize::Small,
        RX,
    )
    .unwrap();
    let with = capture(&mut mem, &mut frames);
    assert_eq!(with.pages(), without.pages());
    assert_eq!(with, without);
    assert!(Snapshot::from_bytes(with.export(&mem, crc32c), Machine::Aarch64, crc32c).is_ok());
}

/// The room to decode a file counts the lists of its files' holes,
/// larger than the file, in a snapshot of this version, one of the
/// previous version and a bundle, for each member; a damaged file, whose
/// lengths point past it, is walked no further than its end.
#[test]
fn decode_room_counts_holes() {
    let mut fs = Fs::new();
    let create = rhizo_fs::OpenFlags {
        write: true,
        create: true,
        ..Default::default()
    };
    // More than the file, whose cell has a 2 MiB page.
    for name in [b"/a", b"/b", b"/c"] {
        let fd = fs.open(None, name, create, 1).unwrap();
        fs.write(fd, b"x", Some(rhizo_fs::DATA_MAX - 1)).unwrap();
    }
    let lists = 3 * rhizo_fs::DATA_MAX / rhizo_fs::BLOCK as u64 * rhizo_fs::SLOT_COST;
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    let snap = Snapshot::capture::<Aarch64>(
        Machine::Aarch64,
        &c,
        &[],
        &WxRanges::default(),
        &fs,
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        unshared,
        false,
        0,
    );
    let now = snap.export(&mem, crc32c);
    let room = Fs::decode_room(snap.files_bytes());
    assert!(room > lists);
    // And a little for the other sections, all of them small.
    let whole = Snapshot::decode_room(&now);
    assert!((room..room + 4096).contains(&whole), "{whole} for {room}");
    // The previous version has the same bytes.
    let mut previous = now.clone();
    previous[8..12].copy_from_slice(&PREVIOUS.to_le_bytes());
    assert_eq!(Snapshot::decode_room(&previous), whole);
    let member = now.len() as u64 + whole;
    let two = [(None, now.clone()), (Some(0), now.clone())];
    let b = bundle::encode(Machine::Aarch64, &two, crc32c);
    let needs = bundle::decode_room(&b);
    assert!((2 * member..2 * member + 64).contains(&needs), "{needs}");
    let mut damaged = now;
    damaged[snap.files_at()..][..8].fill(0xff);
    // What follows the files is taken for what is open in them.
    let most = room + 2 * damaged.len() as u64 + (1 << 20);
    assert!(Snapshot::decode_room(&damaged) <= most);
    let mut damaged = b;
    damaged[24..32].fill(0xff);
    assert!(bundle::decode_room(&damaged) <= 2 * member);
}

/// Change `keep-datagram-peer`, "Upgrade from 20": a version-20 file (the
/// recorded version-19 one, as the last version-20 code upgraded it) reads
/// the same upgraded, no socket of it connected to a peer; a damaged one is
/// refused before conversion. Read directly it is refused, being older
/// than the previous version (D20 of `add-cell-hierarchy`).
#[test]
fn version_20_file_upgrades() {
    let v20 = include_bytes!("../tests/data/version-20.rhz").to_vec();
    assert_eq!(u32::from_le_bytes(v20[8..12].try_into().unwrap()), 20);
    let read = |b: &[u8]| Snapshot::from_bytes(b.to_vec(), Machine::Aarch64, crc32c);
    let up = upgrade(v20.clone(), crc32c).unwrap();
    let new = super::cpu_tests::without_signals(&up);
    let old = &v20[..v20.len() - CHECKSUM];
    assert_eq!(u32::from_le_bytes(new[8..12].try_into().unwrap()), VERSION);
    assert_eq!((&new[..8], &new[12..]), (&old[..8], &old[12..]));
    assert_eq!(read(&v20), Err(FormatError::Version(20)));
    let via = read(&up).unwrap();
    assert_eq!(via.sockets().len(), 5);
    assert!(
        via.sockets()
            .iter()
            .all(|r| !matches!(r.state, rhizo_net::Saved::Peer(..)))
    );
    let mut bad = v20;
    bad[30] ^= 1;
    assert_eq!(upgrade(bad, crc32c), Err(FormatError::Checksum));
}

/// Change `keep-datagram-peer`, "Reset datagram socket in an older file":
/// a datagram socket that lost its address was saved as reset, and its
/// file refused.
#[test]
fn a_reset_datagram_socket_is_read_from_older_files_only() {
    use rhizo_net::{Addr, Family, Options, Record, Saved, Type};
    let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
    let c = cell::<Aarch64>(&mut mem, &mut frames);
    let mut fs = Fs::new();
    fs.socket_fd(0, false, false).unwrap();
    let reset = Record {
        family: Family::Inet,
        ty: Type::Dgram,
        state: Saved::Reset,
        local: None,
        opts: Options::default(),
        parked: None,
    };
    let mut read = |record: &Record, version: u32| {
        let snap = Snapshot::capture::<Aarch64>(
            Machine::Aarch64,
            &c,
            &[],
            &WxRanges::default(),
            &fs,
            std::slice::from_ref(record),
            &Handles::default(),
            0,
            &mut mem,
            &mut frames,
            unshared,
            false,
            0,
        );
        let mut bytes = snap.export(&mem, crc32c);
        if version < 22 {
            bytes.drain(snap.signals..snap.tree); // no signals section yet
        }
        bytes[8..12].copy_from_slice(&version.to_le_bytes());
        let bytes = upgrade(sealed(bytes), crc32c)?;
        let read = Snapshot::from_bytes(bytes, Machine::Aarch64, crc32c);
        read.map(|s| s.sockets())
    };
    let open = Record {
        state: Saved::Open,
        ..reset.clone()
    };
    assert_eq!(read(&reset, 20), Ok(vec![open]));
    for version in [21, 22, 23] {
        assert_eq!(read(&reset, version), Err(FormatError::BadSockets));
    }
    let bound = Record {
        local: Some(Addr::Inet {
            ip: [127, 0, 0, 1],
            port: 80,
        }),
        ..reset
    };
    assert_eq!(read(&bound, 20), Err(FormatError::BadSockets), "an address");
}
