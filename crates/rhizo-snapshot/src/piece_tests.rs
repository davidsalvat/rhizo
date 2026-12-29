//! Files read out of pieces (design D6 of `speed-up-snapshot-transfers`),
//! against the same files read whole by [`Snapshot::from_bytes_on`] and
//! [`bundle::decode`].

use super::base_tests::{DIGEST, RELEASED, cell, exported, files, release, sealed};
use super::pieces::{Limits, MOVED, Pieces, READ, Reading};
use super::*;
use bundle::{BundleError, Reader};
use proptest::prelude::*;
use rhizo_cell::testing::CountingFrames;
use rhizo_hal::testing::FakePhysicalMemory;
use rhizo_mm::paging::Aarch64;
use std::cell::{Cell as Held, RefCell};
use std::sync::OnceLock;

const PIECE: usize = 256 << 10;

const LIMITS: Limits = Limits {
    machine: Machine::Aarch64,
    may: |_| true,
    crc: crc32c,
    on: crc32c_on,
    release,
    most: PIECE,
};

/// 32 MiB of memory from [`Flat::START`] on, where [`frames`] are; reading a
/// frame never written gives what an earlier owner left.
struct Flat(Vec<u8>);

impl Flat {
    const START: u64 = 16 << 20;

    fn new() -> Self {
        Self(vec![0xee; 32 << 20])
    }

    fn at(&mut self, phys: u64, len: usize) -> &mut [u8] {
        &mut self.0[(phys - Self::START) as usize..][..len]
    }
}

impl PhysicalMemory for Flat {
    fn read_u64(&self, phys: u64) -> u64 {
        u64_at(&self.0, (phys - Self::START) as usize)
    }

    fn write_u64(&mut self, phys: u64, value: u64) {
        self.write_bytes(phys, &value.to_le_bytes());
    }

    fn write_bytes(&mut self, phys: u64, data: &[u8]) {
        self.at(phys, data.len()).copy_from_slice(data);
    }
}

fn frames() -> CountingFrames {
    CountingFrames::new(24)
}

/// `bytes` cut at `cuts`.
fn cut(bytes: &[u8], cuts: &[usize]) -> Pieces {
    let mut at: Vec<usize> = cuts.iter().map(|c| c % (bytes.len() + 1)).collect();
    at.extend([0, bytes.len()]);
    at.sort_unstable();
    Pieces::of(at.windows(2).map(|w| bytes[w[0]..w[1]].to_vec()).collect())
}

/// `bytes` in pieces of 256 KiB, as the kernel takes them.
fn as_sent(bytes: &[u8]) -> Pieces {
    in_pieces_of(PIECE, bytes)
}

fn in_pieces_of(piece: usize, bytes: &[u8]) -> Pieces {
    let mut pieces = Pieces::with_room(bytes.len(), piece).unwrap();
    let mut rest = bytes;
    while !rest.is_empty() {
        rest = &rest[pieces.push(&rest[..rest.len().min(77_777)])..];
    }
    pieces
}

/// The checksum of all of `pieces` but its last four bytes.
fn sum_of(pieces: &Pieces) -> u32 {
    let mut sum = 0;
    let end = pieces.len().saturating_sub(CHECKSUM);
    assert!(pieces.each(0..end, |part| sum = crc32c_on(sum, part)));
    sum
}

/// Every frame given back so far is free again; how many pages were.
fn freed(frames: &mut CountingFrames) -> usize {
    let back = RELEASED.with(|r| r.take());
    let pages = back.len();
    back.into_iter().for_each(|(p, s)| frames.free(p, s));
    pages
}

/// What a file or a bundle holds, as [`bundle::decode`] gives it.
type Members = Vec<(Option<u32>, Snapshot)>;

/// A file or a bundle being read.
enum Load {
    File(Reading),
    Bundle(Reader),
}

impl Load {
    fn open(pieces: &Pieces, limits: &Limits) -> Result<Self, BundleError> {
        let sum = sum_of(pieces);
        match pieces.is_bundle() {
            true => Reader::open(pieces, sum, limits).map(Self::Bundle),
            false => Reading::open(pieces, 0..pieces.len(), sum, limits)
                .map(Self::File)
                .map_err(BundleError::Bundle),
        }
    }

    /// One step; whether there is more.
    fn step(
        &mut self,
        pieces: &mut Pieces,
        limits: &Limits,
        base: Option<&Snapshot>,
        mem: &mut Flat,
        frames: &mut CountingFrames,
    ) -> Result<bool, BundleError> {
        match self {
            Self::Bundle(reader) => {
                reader.part(pieces, limits, |r, p| r.pages(p, limits, mem, frames))
            }
            Self::File(reading) => match reading.is_checked() {
                false => reading
                    .together(pieces, limits, |d| base.filter(|_| *d == DIGEST))
                    .map(|_| true),
                true => reading.pages(pieces, limits, mem, frames),
            }
            .map_err(BundleError::Bundle),
        }
    }

    fn finish(self) -> Option<Members> {
        match self {
            Self::File(reading) => reading.finish().map(|s| vec![(None, s)]),
            Self::Bundle(reader) => reader.finish(),
        }
    }

    fn let_go(&mut self, most: usize) -> bool {
        match self {
            Self::File(reading) => reading.let_go(most),
            Self::Bundle(reader) => reader.let_go(most),
        }
    }
}

/// How far [`read`] goes, and what it saw.
#[derive(Default)]
struct Run {
    /// It is let go of after this many steps.
    stop: Option<usize>,
    steps: usize,
    /// The most bytes of the file that a step read.
    longest: usize,
    /// It was let go of with a page whose frame was not all filled.
    half: bool,
}

/// Reads all of `pieces` or as far as `run` says; `None` if it was let go
/// of. What was refused or let go of is given back in parts of some
/// pages, each frame once ([`CountingFrames`] checks that) and no part more
/// than that; and the pieces.
fn read(
    mut pieces: Pieces,
    limits: &Limits,
    base: Option<&Snapshot>,
    mem: &mut Flat,
    frames: &mut CountingFrames,
    run: &mut Run,
) -> Result<Option<Members>, BundleError> {
    let mut load = Load::open(&pieces, limits)?;
    let result = loop {
        if run.stop == Some(run.steps) {
            break Ok(());
        }
        READ.set(0);
        let more = load.step(&mut pieces, limits, base, mem, frames);
        run.steps += 1;
        run.longest = run.longest.max(READ.get());
        match more {
            Ok(true) => {}
            Ok(false) => return Ok(Some(load.finish().expect("all of it"))),
            Err(e) => break Err(e),
        }
    };
    if let Load::File(reading) = &load {
        run.half = reading.is_half_filled();
    }
    let most = 1 + run.steps % 5;
    loop {
        let more = load.let_go(most);
        assert!(freed(frames) <= most);
        if !more {
            break;
        }
    }
    assert!(load.finish().is_none(), "nothing left to use");
    while pieces.let_go(1) {}
    assert_eq!(pieces.held(), 0);
    result.map(|()| None)
}

/// Whether the last four bytes of `file`, no shorter than `least`, are not
/// its checksum.
fn is_wrong(file: &[u8], least: usize) -> bool {
    let end = file.len().saturating_sub(CHECKSUM);
    file.len() >= least && crc32c(&file[..end]).to_le_bytes() != file[end..]
}

/// What reading `file` whole gives; a file, bundle or member whose checksum
/// is wrong is refused for that alone, whatever else is.
fn whole(file: &[u8], base: Option<&Snapshot>) -> Result<Members, BundleError> {
    let least = HEADER + STATE + CHECKSUM;
    let bundle = file.starts_with(bundle::MAGIC);
    if is_wrong(file, if bundle { 24 } else { least }) {
        return Err(BundleError::Bundle(FormatError::Checksum));
    }
    if !bundle {
        let found = |d: &[u8; 64]| base.filter(|_| *d == DIGEST);
        return Snapshot::from_bytes_on(file.to_vec(), Machine::Aarch64, crc32c, found, release)
            .map(|s| vec![(None, s)])
            .map_err(BundleError::Bundle);
    }
    bundle::decode(file, Machine::Aarch64, crc32c).map_err(|e| {
        let BundleError::Member(index, _) = e else {
            return e;
        };
        let end = |at: usize| at + 12 + u64_at(file, at + 4) as usize;
        let at = (0..index).fold(20, |at, _| end(at));
        match is_wrong(&file[at + 12..end(at)], least) {
            true => BundleError::Member(index, FormatError::Checksum),
            false => e,
        }
    })
}

/// The memory of `s`, 4 KiB at a time.
fn memory(s: &Snapshot, mem: &Flat) -> Vec<(u64, PageFlags, Vec<u8>)> {
    let mut out = Vec::new();
    for page in (0..s.pages()).map(|i| s.page(i)) {
        for at in (0..page.size.bytes()).step_by(0x1000) {
            let bytes = match page.data {
                Data::Bytes(b) => b[at as usize..][..0x1000].to_vec(),
                Data::Frame(phys) => mem.0[(phys + at - Flat::START) as usize..][..0x1000].to_vec(),
            };
            out.push((page.virt + at, page.flags, bytes));
        }
    }
    out
}

/// `read` is `whole`: the same members, each with the same memory and the
/// same file but for how large its pages are.
fn assert_same(
    read: &[(Option<u32>, Snapshot)],
    whole: &[(Option<u32>, Snapshot)],
    mem: &Flat,
    pages: bool,
) {
    assert_eq!(read.len(), whole.len());
    for ((up, read), (over, whole)) in read.iter().zip(whole) {
        assert_eq!(up, over);
        assert!(memory(read, mem) == memory(whole, mem));
        assert_eq!(read.files_bytes(), whole.files_bytes());
        assert_eq!(read.sockets_bytes(), whole.sockets_bytes());
        assert_eq!(read.handles_bytes(), whole.handles_bytes());
        assert_eq!(read.tree(), whole.tree());
        let (out, all) = (read.export(mem, crc32c), whole.export(mem, crc32c));
        assert!(!pages || out == all);
        assert!(Snapshot::from_bytes(out, Machine::Aarch64, crc32c).is_ok());
    }
}

/// `file` with every 4 KiB of its pages different.
fn patterned(mut file: Vec<u8>) -> Vec<u8> {
    let snap = Snapshot::from_bytes(file.clone(), Machine::Aarch64, crc32c).unwrap();
    let pages = snap.records + snap.page_count() * RECORD..snap.files;
    for (i, b) in file[pages].iter_mut().enumerate() {
        *b = (i ^ (i >> 8) ^ ((i >> 12) * 31)) as u8;
    }
    sealed(file)
}

/// A file with a 2 MiB page after small ones.
fn with_large() -> &'static [u8] {
    static FILE: OnceLock<Vec<u8>> = OnceLock::new();
    FILE.get_or_init(|| {
        let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(4096));
        let c = cell::<Aarch64>(&mut mem, &mut frames, true, &[(0, 1), (2, 3)]);
        patterned(exported::<Aarch64>(&c, &mut mem, &mut frames))
    })
}

/// A base, and files of every kind with only small pages: one of this
/// version, a delta of it against the base, one of the previous version, a
/// bundle.
fn small() -> (Snapshot, &'static [Vec<u8>; 4]) {
    static FILES: OnceLock<(Vec<u8>, [Vec<u8>; 4])> = OnceLock::new();
    let (base, kinds) = FILES.get_or_init(|| {
        let (base, full) = files(&[(0, 1), (1, 2), (3, 4)], &[(0, 1), (1, 9), (4, 4)]);
        let of_base = delta(&full, &base, &DIGEST, Machine::Aarch64, crc32c).unwrap();
        let (a, b) = files(&[(0, 1), (3, 2)], &[(1, 9)]);
        let members = [(None, patterned(a)), (Some(0), b.clone()), (Some(1), b)];
        let bundle = bundle::encode(Machine::Aarch64, &members, crc32c);
        let previous = include_bytes!("../tests/data/version-22.rhz").to_vec();
        (base, [patterned(full), of_base, previous, bundle])
    });
    let base = Snapshot::from_bytes(base.clone(), Machine::Aarch64, crc32c).unwrap();
    (base, kinds)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    /// The same bytes cut anywhere, read by steps of any size, are the same
    /// snapshots, or the same refusal, as in one buffer: each kind as it is,
    /// cut short, or with a byte changed, under a right checksum or not.
    #[test]
    fn a_file_reads_the_same_however_it_is_cut(
        kind in 0usize..4,
        cuts in proptest::collection::vec(any::<usize>(), 0..12),
        most in 1usize..0x8000,
        short in proptest::option::weighted(0.2, any::<proptest::sample::Index>()),
        change in proptest::option::of((any::<proptest::sample::Index>(), 1u8..)),
        seal in proptest::bool::weighted(0.9),
    ) {
        let (base, kinds) = small();
        let mut file = kinds[kind].clone();
        if let Some(at) = short {
            file.truncate(at.index(file.len()));
        }
        if let Some((at, by)) = change
            && file.len() > CHECKSUM
        {
            // Often in the first bytes, which hold every record.
            let at = at.index(file.len() - CHECKSUM);
            let at = if by % 2 == 0 { at % 1500 } else { at };
            let last = file.len() - 1;
            file[at.min(last)] ^= by;
        }
        if seal && file.len() > CHECKSUM {
            file = sealed(file);
        }
        let whole = whole(&file, Some(&base));
        let (mut mem, mut frames) = (Flat::new(), frames());
        let limits = Limits { most, ..LIMITS };
        let (cut, run) = (cut(&file, &cuts), &mut Run::default());
        let read = read(cut, &limits, Some(&base), &mut mem, &mut frames, run);
        match (&whole, &read) {
            (Ok(whole), Ok(Some(read))) => assert_same(read, whole, &mem, true),
            _ => prop_assert_eq!(whole.err(), read.as_ref().err().copied()),
        }
        drop(read);
        freed(&mut frames);
        prop_assert_eq!(frames.outstanding(), 0, "every frame back");
    }
}

/// Reads `file` by steps of `most` bytes to its end, and once for each step
/// (or, of many, for some sixty of them) let go of after it: whole it is
/// what [`whole`] gives, let go of it gives everything back. Returns how
/// often a page was then half filled.
#[track_caller]
fn stopped_anywhere(file: &[u8], base: Option<&Snapshot>, most: usize, no_large: bool) -> usize {
    let (mut mem, limits) = (Flat::new(), Limits { most, ..LIMITS });
    let mut frames = frames();
    frames.no_large = no_large;
    let mut run = Run::default();
    let out = read(
        as_sent(file),
        &limits,
        base,
        &mut mem,
        &mut frames,
        &mut run,
    );
    let out = out.unwrap().unwrap();
    assert_same(&out, &whole(file, base).unwrap(), &mem, !no_large);
    // A member's header and checksum are looked at with the last of its sum.
    assert!(run.longest <= most + HEADER + CHECKSUM, "{}", run.longest);
    drop(out);
    freed(&mut frames);
    assert_eq!(frames.outstanding(), 0);
    let (steps, mut half) = (run.steps, 0);
    // An odd number apart, to stop at many places in a page.
    let apart = if steps > 400 { (steps / 60) | 1 } else { 1 };
    for stop in (0..steps).step_by(apart) {
        let mut run = Run {
            stop: Some(stop),
            ..Run::default()
        };
        let out = read(
            as_sent(file),
            &limits,
            base,
            &mut mem,
            &mut frames,
            &mut run,
        );
        assert!(out.unwrap().is_none());
        assert_eq!(frames.outstanding(), 0, "stopped after {stop} of {steps}");
        half += usize::from(run.half);
    }
    half
}

/// Every kind of file, by steps from one byte up, some of them no part of a
/// page's size: read on after every step it is the file read whole; let go
/// of after any, also between two bytes of a page, all of it comes back.
#[test]
fn a_file_is_let_go_of_after_any_step() {
    let (base, kinds) = small();
    for (kind, file) in kinds.iter().enumerate() {
        for most in [1, 24, 1000, 4096, 5000, PIECE] {
            let half = stopped_anywhere(file, Some(&base), most, false);
            assert_eq!(
                half > 0,
                kind == 0 && most % 4096 != 0 && most < PIECE,
                "{kind} {most}"
            );
        }
    }
}

/// The same with a 2 MiB page, in its own run of frames or, where none is
/// free, in 512 frames of 4 KiB: let go of between any two of those too.
#[test]
fn a_large_page_is_let_go_of_after_any_step() {
    let file = with_large();
    for (most, no_large) in [
        (PIECE, false),
        (100_000, false),
        (PIECE, true),
        (30_001, true),
    ] {
        let half = stopped_anywhere(file, None, most, no_large);
        assert!(half > 5 || (most == PIECE && no_large), "{half} of {most}");
    }
}

/// With no run of frames, or no leave to take one, a 2 MiB page goes into
/// 512 of 4 KiB, in its place among the others.
#[test]
fn a_large_page_without_a_run_goes_in_small_ones() {
    let file = with_large();
    let whole = Snapshot::from_bytes(file.to_vec(), Machine::Aarch64, crc32c).unwrap();
    let limits = Limits {
        may: |bytes| bytes != LARGE,
        ..LIMITS
    };
    let (mut mem, mut frames) = (Flat::new(), frames());
    let cut = cut(file, &[70_000]);
    let read = read(
        cut,
        &limits,
        None,
        &mut mem,
        &mut frames,
        &mut Run::default(),
    );
    let read = read.unwrap().unwrap().remove(0).1;
    assert_eq!(read.pages(), whole.pages() + 511);
    assert!(memory(&read, &mem) == memory(&whole, &mem));
}

/// A load with many 2 MiB pages, none of which finds a run, moves its
/// records and sections once at most, however large its files are.
#[test]
fn large_pages_without_runs_move_the_sections_once() {
    let (mut mem, mut frames_there) = (FakePhysicalMemory::new(), CountingFrames::new(8192));
    let c = cell::<Aarch64>(&mut mem, &mut frames_there, true, &[(0, 1)]);
    let pt = PageTable::<Aarch64>::from_root(c.root);
    let mut tlb = rhizo_hal::testing::RecordingTlb::default();
    let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let next = 0x4000_0020_0000;
    rhizo_cell::space::map_anonymous(
        &pt,
        &mut mem,
        &mut tlb,
        &mut frames_there,
        next,
        7 * LARGE,
        rw,
    )
    .unwrap();
    let mut held = Fs::new();
    held.write_file(b"/large", &vec![7; 3 << 20]).unwrap();
    let file = exported::<Aarch64>(&c, &mut mem, &mut frames_there);
    let mut taken = Snapshot::from_bytes(file, Machine::Aarch64, crc32c).unwrap();
    assert!(taken.set_files(&held));
    let file = patterned(taken.export(&mem, crc32c));
    let whole = Snapshot::from_bytes(file.clone(), Machine::Aarch64, crc32c).unwrap();
    let limits = Limits {
        may: |bytes| bytes != LARGE,
        ..LIMITS
    };
    let (mut mem, mut frames) = (Flat::new(), frames());
    MOVED.set(0);
    let mut run = Run::default();
    let read = read(
        as_sent(&file),
        &limits,
        None,
        &mut mem,
        &mut frames,
        &mut run,
    );
    let read = read.unwrap().unwrap().remove(0).1;
    assert_eq!(read.pages(), whole.pages() + 8 * 511);
    let (moved, most) = (MOVED.get(), read.bytes.len());
    assert!(moved <= most, "{moved} bytes moved of {most}");
    assert!(memory(&read, &mem) == memory(&whole, &mem));
    assert_eq!(read.files_bytes(), whole.files_bytes());
    assert_eq!(read.tree(), whole.tree());
}

thread_local! {
    /// What was asked for, and after how many times the answer is no.
    static ASKED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    static LEAVE: Held<usize> = const { Held::new(usize::MAX) };
}

/// [`LIMITS`] that say yes to the first [`LEAVE`] questions.
const ASKING: Limits = Limits {
    may: |bytes| {
        ASKED.with(|a| a.borrow_mut().push(bytes));
        ASKED.with(|a| a.borrow().len()) <= LEAVE.get()
    },
    ..LIMITS
};

/// Refused memory at any point, by the limits or for want of a frame, a
/// load is refused for memory and gives everything back; before it takes
/// any it asks, and also for what checking the file takes.
#[test]
fn memory_may_run_out_anywhere() {
    let (base, kinds) = small();
    let large = with_large();
    for (file, no_large) in kinds.iter().map(|f| (&f[..], false)).chain([(large, true)]) {
        let (mut mem, mut frames) = (Flat::new(), frames());
        frames.no_large = no_large;
        let mut go = |leave, limit| {
            LEAVE.set(leave);
            frames.limit = limit;
            let run = &mut Run::default();
            let out = read(
                as_sent(file),
                &ASKING,
                Some(&base),
                &mut mem,
                &mut frames,
                run,
            );
            let pages = frames.outstanding();
            let error = out.as_ref().err().copied();
            drop(out);
            freed(&mut frames);
            assert_eq!(frames.outstanding(), 0);
            (error, pages, ASKED.with(|a| a.take()))
        };
        let (error, pages, asked) = go(usize::MAX, usize::MAX);
        assert_eq!(error, None);
        let times = |n: u64| asked.iter().filter(|&&a| a == n).count();
        assert!(times(FRAME_SIZE) >= pages, "each frame");
        if no_large {
            let copied = file.len() - CHECKSUM - pages * FRAME_SIZE as usize;
            let grown = copied + 511 * RECORD;
            assert_eq!(times(grown as u64), 1, "with its other records");
        }
        if !file.starts_with(bundle::MAGIC) {
            assert!(asked.contains(&Snapshot::decode_room(file)), "{asked:?}");
        }
        let short = |e| {
            matches!(
                e,
                Some(BundleError::Bundle(FormatError::NoMemory))
                    | Some(BundleError::Member(_, FormatError::NoMemory))
            )
        };
        for limit in 0..pages {
            assert!(short(go(usize::MAX, limit).0), "{limit} frames");
        }
        for leave in 0..asked.len() {
            // A no to a 2 MiB run alone would do; here all after it are.
            assert!(short(go(leave, usize::MAX).0), "{leave} times yes");
        }
    }
}

/// No byte is looked at before the checksum of all was right: whichever is
/// wrong, that is what is said, of a file and of a bundle.
#[test]
fn a_wrong_byte_is_a_wrong_checksum() {
    let (_, kinds) = small();
    for file in [&kinds[0], &kinds[2], &kinds[3]] {
        for at in (0..200).chain(file.len() - 200..file.len()) {
            let mut bad = file.clone();
            bad[at] ^= 0x81;
            let pieces = cut(&bad, &[100]);
            let sum = sum_of(&pieces);
            let error = match file.starts_with(bundle::MAGIC) {
                true => Reader::open(&pieces, sum, &LIMITS).err(),
                false => Reading::open(&pieces, 0..bad.len(), sum, &LIMITS)
                    .err()
                    .map(BundleError::Bundle),
            };
            let checksum = BundleError::Bundle(FormatError::Checksum);
            assert_eq!(error, Some(checksum), "byte {at}");
        }
    }
}

/// Spec `snapshots`, "Checksum first in a load": another version or
/// architecture in the header, of a file and of a bundle, is what is said if
/// the checksum is right, and nothing but the checksum if it is not.
#[test]
fn a_header_is_believed_under_a_right_checksum() {
    let (_, kinds) = small();
    let machine = FormatError::Machine {
        expected: Machine::Aarch64 as u16,
        found: Machine::X86_64 as u16,
    };
    for file in [&kinds[0], &kinds[3]] {
        let refused = |file: &[u8]| {
            let mut run = Run::default();
            read(
                as_sent(file),
                &LIMITS,
                None,
                &mut Flat::new(),
                &mut frames(),
                &mut run,
            )
            .expect_err("refused")
        };
        for (at, value, error) in [
            (8, VERSION + 1, FormatError::Version(VERSION + 1)),
            (12, Machine::X86_64 as u32, machine),
        ] {
            let mut other = file.clone();
            other[at] = value as u8;
            assert_eq!(refused(&other), BundleError::Bundle(FormatError::Checksum));
            assert_eq!(refused(&sealed(other)), BundleError::Bundle(error));
        }
    }
}

/// While its pages move, a load and its frames hold no more than the file
/// did, a piece, a step and the page at hand, and the records and sections
/// it copied; with a 2 MiB page among them and in a bundle too.
#[test]
fn a_file_is_never_held_twice() {
    let fills: Vec<(u64, u8)> = (0..600).map(|i| (i, (i % 250) as u8 + 1)).collect();
    let (many, _) = files(&fills, &[]);
    let members = [
        (None, many.clone()),
        (Some(0), many.clone()),
        (Some(0), with_large().to_vec()),
    ];
    let bundle = bundle::encode(Machine::Aarch64, &members, crc32c);
    let small = small().1[3].clone();
    for (file, piece, page) in [
        (many, PIECE, FRAME_SIZE),
        (with_large().to_vec(), PIECE, LARGE),
        (bundle, PIECE, LARGE),
        // Sections of several pieces.
        (small, 64, FRAME_SIZE),
    ] {
        let all = whole(&file, None).unwrap();
        let pages: u64 = all
            .iter()
            .map(|(_, s)| memory(s, &Flat(Vec::new())).len() as u64)
            .sum();
        let copied = file.len() - (pages * FRAME_SIZE) as usize;
        let mut pieces = in_pieces_of(piece, &file);
        let limits = Limits {
            most: piece,
            ..LIMITS
        };
        let (mut mem, mut frames) = (Flat::new(), frames());
        let mut load = Load::open(&pieces, &limits).unwrap();
        while load
            .step(&mut pieces, &limits, None, &mut mem, &mut frames)
            .unwrap()
        {
            let held = pieces.held() + (frames.frames() * FRAME_SIZE) as usize;
            // Of each member, what was copied and is still in a piece.
            let most = file.len() + 2 * piece + page as usize + copied;
            assert!(held <= most, "{held} of {most}");
        }
        let left = pieces.held();
        assert!(left <= 2 * piece, "{left}: more than where the checksum is");
        assert_same(&load.finish().unwrap(), &all, &mem, true);
        freed(&mut frames);
    }
}

/// A base that lends the frame it has for each page.
struct Lends<'a> {
    frames: &'a mut CountingFrames,
    pages: &'a [(u64, u64)],
}

impl Base for Lends<'_> {
    fn share(&mut self, virt: u64, size: PageSize) -> Option<u64> {
        let phys = self.pages.iter().find(|p| p.0 == virt)?.1;
        self.frames.share(phys, size);
        Some(phys)
    }

    fn read(&mut self, _: u64, _: &mut [u8]) -> bool {
        false
    }
}

/// A diff refers to its base's frames once it is checked: let go of then,
/// it gives back what was lent, a page at a time, and the base has its own.
#[test]
fn what_a_base_lent_goes_back() {
    let (base, kinds) = small();
    let mut frames = frames();
    let pages: Vec<(u64, u64)> = (0..base.pages())
        .map(|i| (base.page(i).virt, frames.alloc().unwrap()))
        .collect();
    let mut pieces = as_sent(&kinds[1]);
    let sum = sum_of(&pieces);
    let mut reading = Reading::open(&pieces, 0..pieces.len(), sum, &LIMITS).unwrap();
    loop {
        let lends = Lends {
            frames: &mut frames,
            pages: &pages,
        };
        if !reading
            .together(&mut pieces, &LIMITS, |_| Some(lends))
            .unwrap()
        {
            break;
        }
    }
    let lent = |frames: &CountingFrames| {
        let shared = |p: &&(u64, u64)| frames.is_shared(p.1, PageSize::Small);
        pages.iter().filter(shared).count()
    };
    assert_eq!(lent(&frames), 2, "the code page and the first");
    while reading.let_go(1) {
        assert!(freed(&mut frames) <= 1);
    }
    freed(&mut frames);
    assert_eq!((lent(&frames), frames.outstanding()), (0, pages.len()));
}
