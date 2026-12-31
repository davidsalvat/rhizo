//! Snapshots of cells (spec `snapshots`, design D1–D3 of
//! `add-suspend-resume`, D7 of `add-threads`).
//!
//! A [`Snapshot`] is the encoded byte form itself: capture writes the
//! format directly, and restore reads it in place, so suspending or resuming
//! copies each page exactly once.
//!
//! ```text
//! header   "RHZSNAP1", version u32, machine u16, write-or-execute
//!          ranges u16 (version 9), pages u32, threads u32    (24 bytes)
//! state    brk_start, brk, mmap_next, next thread identifier, then
//!          (version 8) the quotas: memory bytes, CPU ns, CPU ns used,
//!          files (low 32 bits) and sockets (high 32 bits)  (8 x u64)
//! threads  per thread, the current one first: tid, clear_tid, wait kind
//!          (0 runnable, 1 sleep, 2 futex, 3 descriptors), futex address,
//!          futex bitset, time left in ns (u64::MAX: no deadline; version
//!          10: for kinds 0 and 3, that of the call on descriptors the
//!          thread makes again), pc, sp, gpr[31], tls, flags, fp[66]
//!                                                 (107 x u64, 856 bytes each)
//! ranges   per write-or-execute range: start u64, end u64 (version 9)
//! records  per page: virt u64, data offset u64, size u8 (0 = 4 KiB,
//!          1 = 2 MiB), permissions u8 (1 W, 2 USER, 4 NX, 8 write-or-
//!          execute: version 9), kind u8 (0: its contents are in the data;
//!          version 16: 2, the same as the base module's page at its
//!          address, offset 0 and no data), 5 zero bytes
//!                                                     (24 bytes each)
//! data     page contents, in record order
//! files    length u64, then the cell's file system as `rhizo_fs` encodes
//!          it (tree, open descriptions and descriptors, pipes, event
//!          counters, `epoll` instances, working directory; version 7:
//!          the pipe of the host's standard input; version 13: snapshot
//!          views marked read-only, live mount points, an owner's volume
//!          files; version 20: what is open on a volume on disk; version
//!          23: symbolic links, and whether another cell ever could write
//!          in an owner's volume)
//! sockets  length u64, then one record per socket as `rhizo_net` encodes
//!          them (version 6: a connection may be parked in the kernel,
//!          for its cell's own resume);
//!          a socket descriptor's index is its record's
//! handles  (version 12) length u64, then the handles the cell held and the
//!          messages queued on the endpoints of channels kept whole
//!          ([`Handles`], laid out in `handles.rs`; version 13: views,
//!          each naming its live mount point; version 20: volumes on
//!          disk; version 15: the cell's model
//!          sessions, after the messages, only when there is one;
//!          version 17: the turns and answers waiting on them, after the
//!          sessions, only when there is one)
//! signals  (version 22) length u64, then the cell's signal state and timer
//!          (laid out in `signals.rs`), empty for a cell without any
//! tree     (version 11) length u64, then the cell's place in the cell tree,
//!          its policies, copy generation, sticky bit and wipe ranges
//!          ([`TreeState`], laid out in `tree.rs`; version 14: the module
//!          policy; version 16: the BLAKE2b-512 digest of the base module's
//!          file, in a file with base page records; version 18: the
//!          CPU profile and the features it allowed, last); always last
//! ```
//!
//! This code writes version 23 and reads version 22 too, through
//! [`upgrade`], which also converts older versions one step at a time
//! (design D20 of `add-cell-hierarchy`), each step giving the new fields
//! their safest values: version 10 to 11 the safest tree section (egress
//! and ceiling `none`, the limits of its quotas, no CPU set, an unknown
//! number and generation, and the sticky bit set: it may hold a secret),
//! version 11 to 12 no handle, version 12 to 13 no view (a version-12
//! file holds none, and reads the same in version 13), version 13 to 14
//! the empty module policy (a version-13 tree section reads as that in
//! version 14), version 14 to 15 no model session (a version-14 handles
//! section ends after its messages, as a version-15 one without a
//! session does), version 15 to 16 no base (a version-15 file has zeros
//! where version 16 marks base page records and a base digest), version
//! 16 to 17 no message waiting on a model session (a version-16 handles
//! section ends after its sessions, as a version-17 one whose sessions
//! have none does), version 17 to 18 the `host` profile with its
//! features unrecorded (what a version-17 cell saw is in no file; it
//! loads as before, and its next capture records them), version 18 to 19
//! no tracked save, version 19 to 20 no volume on disk (a version-19 file
//! holds none, nor a call that moved a part of its bytes, and reads the
//! same in version 20), version 20 to 21 no peer of a connected datagram
//! socket and no refused connection (a version-20 file does not say them),
//! version 21 to 22 no signal state: default actions, nothing blocked or
//! pending, no timer (a version-21 file does not say them), version 22 to
//! 23 no link (a version-22 file holds none). The kernel
//! reads only the current and the previous version; `rhizo snapshot
//! upgrade` converts older files.
//!
//! A delta file (version 16, design D4 of `add-cell-modules`) records the
//! pages it shares with its base module instead of holding them: they
//! load only against that base, named by digest ([`Base`],
//! [`Snapshot::from_bytes_on`]), whose frames they then share; [`delta`]
//! makes one on the host.
//!
//! Every value is little endian; records are sorted by address.
//!
//! The exported form, which leaves the kernel (a file, design D1 of
//! `snapshots-on-disk`), is these bytes followed by their CRC-32C
//! (4 bytes); [`Snapshot::from_bytes`] checks it after the header.
//!
//! In the kernel, a snapshot refers to the pages its cell shared with
//! another (a template, a fork, a loaded image) instead of copying them
//! (design D1-D3 of `add-shared-snapshots`): such a record has 1 in its
//! first reserved byte and the page's physical address as its offset, and
//! no data. The snapshot holds a reference to each of those frames until it
//! is dropped. Those records never leave the kernel: [`Snapshot::export`]
//! writes the pages' contents in their place, and [`Snapshot::from_bytes`]
//! refuses them. Base page records become such records when they load.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use rhizo_cell::elf::Machine;
use rhizo_cell::quota::{self, Meter, Quota};
use rhizo_cell::signals::{Notice, Signals};
use rhizo_cell::space::{Frames, WxRanges};
use rhizo_cell::threads::{Thread, Threads, Wait};
use rhizo_cell::words::Words;
use rhizo_cell::{Cell, KV_BASE, MMAP_BASE, Registers, USER_END, USER_START};
use rhizo_fs::Fs;
use rhizo_hal::PhysicalMemory;
use rhizo_mm::FRAME_SIZE;
use rhizo_mm::paging::{EntryFormat, MapError, PageFlags, PageSize, PageTable};
use rhizo_net::Record;

mod base;
pub mod bundle;
mod handles;
pub mod outgoing;
pub mod pieces;
mod signals;
mod tree;
pub use base::{
    Base, ChainError, Saved, delta, is_diff_save, name_base, rebuild, rebuild_chain, saved,
};
pub use handles::{Handle, Handles, Kind as HandleKind, Session};
pub use tree::TreeState;

/// The sockets, handles and signals sections with nothing in them: their
/// lengths, and the counts of the first two.
const NO_SECTIONS: usize = (8 + 4) + (8 + 8) + 8;

/// Files whose size decoded nobody noted, or that take as many pages or
/// more, next to which counting them again is nothing.
const UNNOTED: u16 = u16::MAX;

/// Fewer bytes are kept until the last page is restored: giving them back
/// takes longer than it is worth.
const WORTH_FORGETTING: usize = 16 * FRAME_SIZE as usize;

/// The first bytes of a snapshot file.
pub const MAGIC: &[u8; 8] = b"RHZSNAP1";
/// The copy generation of a cell loaded from a version-10 file, which does
/// not hold it (design D22 of `add-cell-hierarchy`): the kernel then gives
/// the cell a value its source cannot have seen.
pub const UNKNOWN_GENERATION: u64 = u64::MAX;
/// Format version written by this code.
pub const VERSION: u32 = 23;
/// The version before it, which the kernel also reads (design D20 of
/// `add-cell-hierarchy`).
pub const PREVIOUS: u32 = 22;
/// The oldest version [`upgrade`] converts, one version at a time.
pub const OLDEST: u32 = 10;
const HEADER: usize = 24;
const STATE: usize = 8 * 8;
/// Words per thread: 6 of identity and wait (the first one's upper half,
/// version 20, the bytes its call in progress moved already), then the
/// registers.
const THREAD_WORDS: usize = 6 + 35 + 66;
const THREAD: usize = THREAD_WORDS * 8;
/// Most bytes one call moves, as on Linux.
const DONE_MAX: u64 = 0x7fff_f000;
const RECORD: usize = 24;
/// What a socket with a handle takes at most while it is captured, listed and
/// written: its record with the longest path and its handle with the longest
/// label, in lists that grow, then in the snapshot
/// ([`Snapshot::capture_room`]).
const HELD_ROOM: usize = 2048;
/// The most bytes after the pages that a capture makes room for before it
/// knows whether it copies any.
const REST_AT_ONCE: usize = 16 << 10;
/// Threads restored without asking: their table (under 60 KiB) fits in what
/// the kernel keeps free for itself.
pub const FEW_THREADS: usize = 64;
/// Bytes of a write-or-execute range: start and end.
const RANGE: usize = 16;
/// The first reserved byte of a record, its kind: 1 if it refers to a
/// frame, [`BASE`] for a base page record, 0 otherwise.
const REFERS: usize = 18;
/// The kind of a base page record (version 16).
const BASE: u8 = 2;
/// The byte of a record whose bit 0 marks the page clean (change
/// `diff-save`, design D4): unchanged since the cell's last tracked save.
/// In the kernel's snapshots only: a file has 0 there.
const CLEAN_AT: usize = REFERS + 1;
/// The bit of a record's [`CLEAN_AT`] byte that marks the first of 512
/// records of 4 KiB pages that a tracked save found to be one 2 MiB page
/// written densely since the save before (change `smaller-diffs`, design
/// D1): a resume that gives the frames back maps them as one 2 MiB page
/// again, if they still are one ([`Snapshot::restore_run`]). In the
/// kernel's snapshots only: a file has 0 there, and one with it set is
/// refused; a copy laid out anew ([`Snapshot::move_to`]) drops it.
const JOINED: u8 = 2;
/// Of the 512 pages of one 2 MiB page, how many written since the cell's
/// last tracked save make the next tracked save join them (design D1 of
/// `smaller-diffs`, measured).
pub const JOIN: usize = 256;
/// Bytes of a 2 MiB page, and its 4 KiB pages.
const LARGE: u64 = rhizo_mm::LARGE_PAGE_SIZE;
const ENTRIES: usize = (LARGE / FRAME_SIZE) as usize;

/// The address and frame of `page`, whose record's kind is `kind`, if it
/// may be part of a run that joins (design D1 of `smaller-diffs`): a 4 KiB
/// page the snapshot refers to, writable, neither executable nor
/// write-or-execute. A page of a wipe range never is: its contents are
/// copied, as zeros.
fn joins(page: &Page<'_>, kind: u8) -> Option<(u64, u64)> {
    let f = page.flags;
    match page.data {
        Data::Frame(phys)
            if kind == 1
                && page.size == PageSize::Small
                && f.is_writable()
                && !f.is_executable()
                && !f.contains(PageFlags::WRITE_OR_EXEC) =>
        {
            Some((page.virt, phys))
        }
        _ => None,
    }
}
/// The kind of a record whose frame the snapshot gave back to the cell it
/// restored (change `incremental-suspend`): in memory only, never
/// released, never exported.
const GIVEN: u8 = 3;
/// "No deadline" in a thread's time left.
const NO_DEADLINE: u64 = u64::MAX;
/// Bytes of the checksum that ends the exported form.
const CHECKSUM: usize = 4;

/// Why bytes are not a snapshot this kernel can resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatError {
    /// Shorter than its header, state, records or data say.
    Truncated,
    /// Not a Rhizo snapshot.
    BadMagic,
    /// Written by another format version.
    Version(u32),
    /// Taken on another architecture.
    Machine { expected: u16, found: u16 },
    /// The checksum does not match: the bytes were damaged or cut.
    Checksum,
    /// Record `index` is malformed: size, permissions, address, alignment,
    /// order or data offset.
    BadPage { index: usize },
    /// Thread `index` is malformed: identifier (zero, repeated or not below
    /// the next one), wait kind, futex address or bitset; or there is none.
    BadThread { index: usize },
    /// The write-or-execute ranges are unaligned, empty, out of order,
    /// touching, below `USER_START`, past `USER_END`, in the KV range or
    /// too many.
    BadRanges,
    /// The files section does not decode to a consistent file system.
    BadFiles,
    /// The sockets section does not decode, or its records do not match
    /// the socket descriptors one to one.
    BadSockets,
    /// The tree section does not decode: an unknown budget mode or policy,
    /// a malformed rule or label, a CPU weight out of bounds, bad wipe
    /// ranges, or a length unlike its contents.
    BadTree,
    /// The handles section does not decode (version 12): a kind, right or
    /// label out of range, a record naming no socket of its kind (an
    /// endpoint) or no live mount point (a view, version 13), more
    /// records than a cell holds, a message past its bounds or on an
    /// endpoint no record names, a length unlike its contents.
    BadHandles,
    /// The signals section does not decode (version 22): a handler, number,
    /// mask or alternate stack no system call sets, a thread the snapshot
    /// does not have, more queued signals than a cell holds, a length
    /// unlike its contents.
    BadSignals,
    /// Registers the kernel cannot enter safely: a program counter (or, on
    /// x86_64, a thread pointer) outside the cell's addresses, or reserved
    /// `MXCSR` bits, any of which would fault in the kernel itself. Or a
    /// heap or a mapping cursor no cell has: below [`USER_START`], or
    /// outside where the kernel maps.
    BadState,
    /// It has base page records, and no module with the base digest it
    /// names is loaded (version 16, design D4 of `add-cell-modules`).
    NoBase,
    /// The kernel has no room to decode it (its files are copied as they
    /// are checked): the kernel's refusal, never [`Snapshot::from_bytes`]'s.
    NoMemory,
}

/// The plain state of a suspended cell besides its memory and threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub brk_start: u64,
    pub brk: u64,
    pub mmap_next: u64,
    /// The cell's quotas and the CPU time it used (spec `isolation`).
    pub quota: Quota,
    pub cpu_ns: u64,
}

/// One page of a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page<'a> {
    pub virt: u64,
    pub size: PageSize,
    pub flags: PageFlags,
    pub data: Data<'a>,
}

/// Where the contents of a page of a snapshot are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Data<'a> {
    /// In the snapshot.
    Bytes(&'a [u8]),
    /// In the frame at this physical address, which the snapshot holds a
    /// reference to: shared with other holders, or its own (taken from a
    /// cell that ended, change `incremental-suspend`).
    Frame(u64),
}

/// Copies the `size` of contents of `page` from its byte `at` on to `phys`.
fn copy_in(page: &Page, at: u64, size: PageSize, phys: u64, mem: &mut impl PhysicalMemory) {
    let n = size.bytes();
    match page.data {
        Data::Bytes(data) => mem.write_pages(phys, &data[at as usize..(at + n) as usize]),
        Data::Frame(from) => mem.copy(from + at, phys, n),
    }
}

/// Restores the 2 MiB `page` as 4 KiB pages, for want of a 2 MiB run. It
/// has every frame before it maps one, and the first one mapped brings the
/// only tables needed, so nothing is mapped if memory runs out.
#[cold]
#[inline(never)]
fn restore_in_small_pages<F: EntryFormat>(
    page: &Page,
    flags: PageFlags,
    pt: &PageTable<F>,
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
) -> Result<(), MapError> {
    let count = (page.size.bytes() / FRAME_SIZE) as usize;
    let mut got = Vec::new();
    got.try_reserve_exact(count)
        .map_err(|_| MapError::OutOfFrames)?;
    got.extend(core::iter::from_fn(|| frames.alloc()).take(count));
    let mut mapped = 0;
    let mut result = match got.len() == count {
        true => Ok(()),
        false => Err(MapError::OutOfFrames),
    };
    while result.is_ok() && mapped < count {
        let (at, phys) = (mapped as u64 * FRAME_SIZE, got[mapped]);
        copy_in(page, at, PageSize::Small, phys, mem);
        let table = &mut || frames.alloc();
        result = pt.map(mem, table, page.virt + at, phys, PageSize::Small, flags);
        mapped += usize::from(result.is_ok());
    }
    for &phys in &got[mapped..] {
        frames.free(phys, PageSize::Small);
    }
    result
}

/// Drops one reference to a frame a snapshot refers to, which the meter
/// counts if the snapshot has one ([`Snapshot::count_by`]).
pub type Release = fn(u64, PageSize, Option<&Meter>);

/// A validated snapshot, in its encoded form.
#[derive(Debug)]
pub struct Snapshot {
    bytes: Vec<u8>,
    /// Records that refer to a frame.
    frames: u32,
    release: Release,
    /// Counts the frames it refers to, if its cell was of a family of forks
    /// (design D6 of `count-inherited-memory`); not encoded.
    meter: Option<Box<Meter>>,
    /// Where the page records start (after the threads and ranges), read
    /// once: every page lookup needs it.
    records: usize,
    /// The identifier of the cell it was taken from in this kernel; 0 for
    /// one read from bytes, which names no cell here.
    origin: u32,
    /// The domain of that cell when it was taken (design D21 of
    /// `add-cell-hierarchy`): the frames it refers to are of this domain or
    /// public. 0 for one read from bytes, which refers to no frame.
    domain: u32,
    /// Where the files section starts (its length), after the pages'
    /// data, found once: every resume reads it.
    files: usize,
    /// Where the signals section starts (its length), as well.
    signals: usize,
    /// Where the tree section starts (its length), found once: every
    /// resume reads it.
    tree: usize,
    /// The pages its files take decoded, noted as it was taken: 0 for the
    /// tree every cell given none starts with, which is shared, and
    /// [`UNNOTED`] if nobody noted them ([`mark_files`](Self::mark_files));
    /// not encoded.
    file_pages: u16,
    /// Restoring it gives back the frames it alone holds
    /// ([`give_back`](Self::give_back)); not encoded.
    gives: bool,
    /// Taken from a cell saved with tracking, or saved so: its records may
    /// hold clean marks (change `diff-save`), which restore looks for only
    /// then; not encoded, false for one read from bytes.
    tracked: bool,
    /// The file the cell was started from, by its number in the files
    /// section, for a resume in this kernel (design D3 of
    /// `add-bun-workload`); not encoded, `None` for one read from bytes.
    program: Option<rhizo_fs::Ino>,
}

impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

impl Eq for Snapshot {}

impl Drop for Snapshot {
    fn drop(&mut self) {
        if self.frames == 0 {
            return;
        }
        // From the records' bytes: one refused while its base pages load
        // may still hold base page records, which have no data.
        for i in 0..self.page_count() {
            if let Some((phys, size)) = self.refers_to(i) {
                (self.release)(phys, size, self.meter.as_deref());
            }
        }
    }
}

/// The `N` bytes at `at`, validated by `from_bytes` or written by
/// `capture`, copied once so their words are read whole (change
/// `aligned-decode-aarch64`).
fn record<const N: usize>(bytes: &[u8], at: usize) -> Words<N> {
    Words::new(bytes[at..].first_chunk().expect("a validated record"))
}

/// Where thread `index`'s record starts.
fn thread_at(index: usize) -> usize {
    HEADER + STATE + index * THREAD
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut word = [0u8; 8];
    word.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(word)
}

fn encode_flags(f: PageFlags) -> u8 {
    // A copy-on-write page is writable for the cell; its copy is private.
    (f.contains(PageFlags::WRITABLE) || f.contains(PageFlags::COPY_ON_WRITE)) as u8
        | ((f.contains(PageFlags::USER) as u8) << 1)
        | ((f.contains(PageFlags::NO_EXECUTE) as u8) << 2)
        | ((f.contains(PageFlags::WRITE_OR_EXEC) as u8) << 3)
}

fn decode_flags(b: u8) -> Option<PageFlags> {
    let mut f = PageFlags::USER;
    if b & 2 == 0 || b & !15 != 0 {
        return None; // only user pages, no unknown bits
    }
    if b & 1 != 0 {
        f = f | PageFlags::WRITABLE;
    }
    if b & 4 != 0 {
        f = f | PageFlags::NO_EXECUTE;
    }
    // W^X: writable pages are never executable, and a write-or-execute
    // page is one of the two (writing or running), never neither.
    let wx = b & 8 != 0;
    if wx {
        f = f | PageFlags::WRITE_OR_EXEC;
    }
    let ok =
        !(f.is_writable() && f.is_executable()) && (!wx || f.is_writable() == !f.is_executable());
    ok.then_some(f)
}

/// The result of a call on a descriptor closed under it.
const EBADF: u64 = -9i64 as u64;

/// What the words of a thread depend on in its cell.
#[derive(Clone, Copy)]
struct Around {
    machine: Machine,
    /// It has no other thread.
    alone: bool,
    /// It has signal state.
    signaled: bool,
    /// The thread whose call is open, 0 for none.
    open: u32,
}

/// The words of thread `t` in the format; deadlines become time left after
/// `now` (at least 1 ns, so a due deadline stays a deadline). `kept` is the
/// deadline of the call on descriptors a runnable thread makes again. A
/// mount is named by its mount point in `files`.
///
/// One that makes its call again and has threads beside it (not `alone`),
/// which may replace the descriptor meanwhile, or signal state, as a signal
/// may end the call, waits on descriptors in the format: whoever restores
/// it has it make the call again (design D6 of `bound-long-calls`). A call a
/// sibling ended already is over in it. One cut between two pieces waits the
/// same way, but for one at its descriptor's own offset, for whose end its
/// siblings wait (`open`): it is saved as one that computes, with its count.
fn thread_words<'t>(
    t: &'t Thread,
    around: Around,
    files: &Fs,
    kept: Option<u64>,
    now: u64,
) -> impl Iterator<Item = u64> + use<'t> {
    let Around {
        machine,
        alone,
        signaled,
        open,
    } = around;
    let left = |until: u64| until.saturating_sub(now).max(1);
    let over = matches!(t.wait, Wait::Closed).then_some(match t.done {
        0 => EBADF,
        moved => moved.into(),
    });
    let (kind, addr, bitset, time) = match t.wait {
        // A thread waiting on descriptors is back at its system-call
        // instruction: it makes its call again with the time it had left
        // (design D3 of `add-sockets-and-poll`, D5 of `snapshots-on-disk`).
        Wait::Again if !alone || signaled => (3, 0, 0, kept.map_or(NO_DEADLINE, left)),
        Wait::Answered if !alone => (3, 0, 0, NO_DEADLINE),
        Wait::Cut if !alone && t.tid != open => (3, 0, 0, NO_DEADLINE),
        Wait::Ready | Wait::Again | Wait::Answered | Wait::Cut => {
            (0, 0, 0, kept.map_or(NO_DEADLINE, left))
        }
        Wait::Closed | Wait::Rest(_) => (0, 0, 0, NO_DEADLINE),
        Wait::Io { until } => (3, 0, 0, until.map_or(NO_DEADLINE, left)),
        Wait::Sleep(until) => (1, 0, 0, left(until)),
        Wait::Futex {
            addr,
            bitset,
            until,
        } => (2, addr, bitset as u64, until.map_or(NO_DEADLINE, left)),
        // Back at its system-call instruction, which asks the disk, or the
        // host, again.
        Wait::Volume | Wait::Reply => (if alone { 0 } else { 3 }, 0, 0, NO_DEADLINE),
        // The commit is another by the time the cell runs again.
        Wait::Commit { result, mount, .. } => {
            let at = files.mount_point_of(mount).unwrap_or(u32::MAX);
            (4, at.into(), 0, result as u64)
        }
    };
    let r = &t.regs;
    let mut gpr = r.gpr;
    let (mut pc, mut done) = (r.pc, t.done);
    if done & Thread::CUT != 0 {
        done = 0; // made again from its start
    }
    if let Some(result) = over {
        gpr[0] = result;
        pc += if machine == Machine::X86_64 { 2 } else { 4 };
        done = 0;
    }
    [
        t.tid as u64 | (done as u64) << 32,
        t.clear_tid,
        kind,
        addr,
        bitset,
        time,
        pc,
        r.sp,
    ]
    .into_iter()
    .chain(gpr)
    .chain([r.tls, r.flags])
    .chain(r.fp.0)
}

/// Reads into `out`, zeroed, what the large page at `phys`, mapped at
/// `virt`, holds outside the `wiped` ranges. Nothing maps a page partly in
/// one (change `wiped-parts-stay-split`); should a cell have such a page,
/// what it did not mark is not lost.
#[cold]
fn read_unwiped(
    mem: &impl PhysicalMemory,
    phys: u64,
    virt: u64,
    wiped: &[(u64, u64)],
    out: &mut [u8],
) {
    let end = virt + out.len() as u64;
    let mut at = virt;
    // The ranges are in order, and apart.
    for &(s, e) in wiped.iter().chain([&(end, end)]) {
        let to = s.min(end);
        if at < to {
            let part = (at - virt) as usize..(to - virt) as usize;
            mem.read_pages(phys + (at - virt), &mut out[part]);
        }
        at = at.max(e);
    }
}

impl Snapshot {
    /// Captures `cell` (not running), its write-or-execute and wipe ranges
    /// `wx` and the user half of its page table (its wipe ranges' pages as
    /// zeros); its threads' deadlines, and
    /// `deadlines` (thread, deadline) of the calls on descriptors they make
    /// again, are kept as time left after monotonic time `now`. `files`
    /// refers to its sockets by index in `sockets`, as `handles` does.
    ///
    /// Every table of the cell is made its own first, without copying a
    /// page ([`PageTable::unshare_tables`]); then a page other cells share
    /// read-only is referred to, with one more reference from `frames`.
    /// With `ending` (the caller frees the cell right after: a suspend),
    /// so is every page the cell holds alone, whose frame then passes to
    /// the snapshot without a copy (design D2 of `incremental-suspend`);
    /// otherwise those are copied. Pages of the wipe ranges are copied as
    /// zeros. The snapshot gives each reference back through `release` when
    /// dropped. Short of frames for the tables, or with a frame's count
    /// full, it copies instead. The cell's memory is left mapped; the
    /// caller frees it.
    ///
    /// `most` is how many pages the cell has, as the caller counted them:
    /// room for their records, which grows if there are more.
    #[allow(clippy::too_many_arguments)]
    pub fn capture<F: EntryFormat>(
        machine: Machine,
        cell: &Cell,
        deadlines: &[(u32, u64)],
        wx: &WxRanges,
        files: &Fs,
        sockets: &[Record],
        handles: &Handles,
        now: u64,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        release: Release,
        ending: bool,
        most: usize,
    ) -> Self {
        let pt = PageTable::<F>::from_root(cell.root);
        let own = pt.unshare_tables(mem, frames).is_ok();
        let mem = &*mem;
        // Pages of the wipe ranges are captured as zeros: whoever resumes or
        // loads the snapshot gets a copy (design D22 of `add-cell-hierarchy`).
        let wiped = |virt: u64, size: PageSize| {
            let end = virt + size.bytes();
            wx.wiped().iter().any(|&(s, e)| virt < e && s < end)
        };
        let threads = cell.threads.len();
        let ranges = wx.ranges();
        let records_start = HEADER + STATE + threads * THREAD + ranges.len() * RANGE;
        // Encoded in place below: a vector of its own would grow to twice
        // the files, then be copied (a cell's files reach 256 MiB). Their
        // length makes room for them; the section's length is what was
        // written, as a volume the cell owns may change between the two.
        let files_len = files.encoded_len();
        let mut records = Vec::new();
        rhizo_net::encode_records(sockets, &mut records);
        // Room for the lengths of both sections, empty in most cells.
        let mut held = Vec::with_capacity(16);
        handles::encode(handles, &mut held); // with its length
        let signals = held.len();
        let alarm = match cell.threads.alarm {
            u64::MAX => u64::MAX,
            due => due.saturating_sub(now).max(1),
        };
        signals::encode(cell.signals.as_deref(), alarm, &mut held);
        // Its policies are the defaults until the kernel sets its node's
        // (`set_tree`).
        let mut tree = Vec::new();
        tree::encode(
            &TreeState {
                spec: rhizo_cap::Spec {
                    limits: limits_of(&cell.quota),
                    ..rhizo_cap::Spec::default()
                },
                pid: cell.pid,
                generation: cell.generation,
                exposed: cell.exposed,
                wiped: wx.wiped().to_vec(),
                // Unrecorded until the kernel, which holds what the
                // profile shows, records it (`set_cpu`).
                cpu: rhizo_cell::cpu::Seen {
                    name: cell.cpu.name,
                    features: None,
                },
            },
            &mut tree,
        );
        // Allocated at its final size, but for the pages it copies, which
        // the walk finds, and filled in place. With room for the largest
        // tree section without a module policy, so that `set_tree` rewrites
        // it in place: growing the vector would copy every page held here,
        // and leave the kernel heap holding the snapshot twice. Only a cell
        // with a module policy, which few have, grows it, by exactly what
        // the policy needs: room for the largest one (about 10 KiB) in every
        // snapshot cost a scenario of 45 cells 400 KiB
        // (`laptop.memory_bytes`). The room is capacity only, never zeroed.
        let rest = 16 + files_len + records.len() + held.len() + tree.len().max(tree::ROOM);
        // What follows the pages is there twice while the snapshot grows:
        // in the first allocation only if it is small, as it is but for
        // files and many handles.
        let after = if rest <= REST_AT_ONCE { rest } else { 0 };
        let mut b = Vec::with_capacity(records_start + most * RECORD + after);
        b.resize(records_start, 0u8);
        // The record of every page, in one walk. That of a page to copy has
        // its frame until it is copied below, its reference the cell's.
        let (mut data_len, mut frames_held) = (0usize, 0);
        pt.for_each_lower_leaf_marked(mem, cell.tracked, &mut |virt, phys, size, flags| {
            // The AArch64 return page of signal handlers is the kernel's,
            // mapped again when a handler needs it (design D5 of
            // `add-signals`): never in a snapshot.
            if virt >= USER_END {
                return;
            }
            let wiped = wiped(virt, size);
            // A frame the cell holds alone is no one else's to change once
            // the cell ends: with `ending`, referred to. One it shares is
            // referred to read-only only. With every table its own, a
            // writable entry is the frame's only one (copy-on-write
            // invariant): without `ending` it is copied, unasked.
            let refer = own
                && !wiped
                && match flags.is_writable() {
                    true => ending && !frames.is_shared(phys, size),
                    false => ending || frames.is_shared(phys, size),
                }
                && frames.try_share(phys, size);
            match refer {
                true => frames_held += 1,
                false => data_len += size.bytes() as usize,
            }
            let mut r = [0; RECORD];
            r[..8].copy_from_slice(&virt.to_le_bytes());
            r[8..16].copy_from_slice(&phys.to_le_bytes());
            r[16] = (size == PageSize::Large) as u8;
            r[17] = encode_flags(flags);
            r[REFERS] = refer as u8;
            // A page of the wipe ranges is zeros here, whatever the last
            // tracked save holds: never "the same as the base".
            r[CLEAN_AT] = (flags.contains(PageFlags::CLEAN) && !wiped) as u8;
            b.extend_from_slice(&r);
        });
        let data_start = b.len();
        let pages = (data_start - records_start) / RECORD;
        let data_end = data_start + data_len;
        b.reserve_exact(data_len + rest);
        b.resize(data_end + 8, 0u8);
        let mut at = 0;
        let mut put = |bytes: &[u8]| {
            b[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        put(MAGIC);
        put(&VERSION.to_le_bytes());
        put(&(machine as u16).to_le_bytes());
        // At most 64 ranges (`WxRanges`).
        put(&(ranges.len() as u16).to_le_bytes());
        put(&(pages as u32).to_le_bytes());
        put(&(threads as u32).to_le_bytes());
        let state = [
            cell.brk_start,
            cell.brk,
            cell.mmap_next,
            cell.threads.next_tid() as u64,
            cell.quota.memory,
            cell.quota.cpu_ns,
            cell.cpu_ns,
            cell.quota.files as u64 | (cell.quota.sockets as u64) << 32,
        ];
        let kept = |tid| deadlines.iter().find(|d| d.0 == tid).map(|d| d.1);
        let around = Around {
            machine,
            alone: cell.threads.len() == 1,
            signaled: cell.signals.is_some(),
            open: cell.threads.open,
        };
        let words = cell
            .threads
            .iter()
            .flat_map(|t| thread_words(t, around, files, kept(t.tid), now));
        let ranges = ranges.iter().flat_map(|&(start, end)| [start, end]);
        for v in state.into_iter().chain(words).chain(ranges) {
            put(&v.to_le_bytes());
        }
        if data_len > 0 {
            let (head, data) = b.split_at_mut(data_start);
            let mut offset = 0;
            for r in head[records_start..].chunks_exact_mut(RECORD) {
                if r[REFERS] == 1 {
                    continue;
                }
                let (virt, phys) = (u64_at(r, 0), u64_at(r, 8));
                let size = match r[16] {
                    1 => PageSize::Large,
                    _ => PageSize::Small,
                };
                r[8..16].copy_from_slice(&(offset as u64).to_le_bytes());
                let to = &mut data[offset..offset + size.bytes() as usize];
                if !wiped(virt, size) {
                    mem.read_pages(phys, to);
                } else if size != PageSize::Small {
                    read_unwiped(mem, phys, virt, wx.wiped(), to);
                }
                offset += to.len();
            }
        }
        // The rest is appended within the capacity, unless a volume grew.
        files.encode(&mut b);
        let written = (b.len() - data_end - 8) as u64;
        b[data_end..data_end + 8].copy_from_slice(&written.to_le_bytes());
        b.extend_from_slice(&(records.len() as u64).to_le_bytes());
        b.extend_from_slice(&records);
        let signals = b.len() + signals;
        b.extend_from_slice(&held);
        let tail = b.len();
        b.extend_from_slice(&tree); // with its length
        Self {
            bytes: b,
            frames: frames_held,
            release,
            meter: None,
            records: records_start,
            origin: cell.id,
            domain: cell.domain,
            files: data_end,
            signals,
            tree: tail,
            file_pages: UNNOTED,
            gives: false,
            tracked: cell.tracked,
            program: files.named_program(),
        }
    }

    /// What the frames it refers to count in a family of forks, but for
    /// those `is_kept` says count for nobody.
    pub fn counts(&self, is_kept: impl Fn(u64) -> bool) -> u64 {
        (0..self.page_count())
            .map(|i| self.page(i))
            .filter(|p| matches!(p.data, Data::Frame(phys) if !is_kept(phys)))
            .map(|p| quota::count(p.size))
            .sum()
    }

    /// Counts the frames it refers to by `meter`, which counts them already
    /// ([`Meter::refer`]), until it gives them back.
    pub fn count_by(&mut self, meter: Meter) {
        self.meter = Some(Box::new(meter));
    }

    /// The meter that counts the frames it refers to, if one does.
    pub fn meter(&self) -> Option<&Meter> {
        self.meter.as_deref()
    }

    /// The snapshot as bytes that stand alone, to leave the kernel: the
    /// contents of the frames it refers to are written in their place
    /// (design D2 of `add-shared-snapshots`), then the checksum (D1 of
    /// `snapshots-on-disk`), computed by `crc` (a [`Crc32c`]). The snapshot
    /// keeps its references.
    pub fn export(&self, mem: &impl PhysicalMemory, crc: Crc32c) -> Vec<u8> {
        let b = match self.frames {
            0 => {
                let mut b = Vec::with_capacity(self.bytes.len() + CHECKSUM);
                b.extend_from_slice(&self.bytes);
                b
            }
            _ => self.laid_out(mem, &mut |_, _| false, false),
        };
        self.sealed(b, crc)
    }

    /// `b`, laid out from this snapshot, as a file: no page marked clean,
    /// then the checksum.
    fn sealed(&self, mut b: Vec<u8>, crc: Crc32c) -> Vec<u8> {
        self.unmark(&mut b);
        let sum = crc(&b);
        b.extend_from_slice(&sum.to_le_bytes());
        b
    }

    /// Leaves no page marked clean in `b`, which starts as a file of this
    /// snapshot.
    fn unmark(&self, b: &mut [u8]) {
        if self.tracked {
            for i in 0..self.page_count() {
                b[self.records + i * RECORD + CLEAN_AT] = 0;
            }
        }
    }

    /// A tracked or diff save (change `diff-save`, design D2): the
    /// snapshot as bytes that stand alone, as [`export`](Self::export).
    /// With `since`, the export id of the cell's last tracked save, a diff
    /// of it, every clean page a base page record (the host names the base
    /// by digest before loading it). With `id`, the file's export id: then
    /// the snapshot holds `id` as the cell's last tracked save, and every
    /// page but write-or-execute ones is clean, unchanged since this save
    /// (read-only ones too: change `smaller-diffs`, design D2). A diff without
    /// `id` changes neither, so the next diff is still against `since`.
    pub fn export_tracked(
        &mut self,
        mem: &impl PhysicalMemory,
        crc: Crc32c,
        id: Option<u64>,
        since: Option<u64>,
    ) -> Vec<u8> {
        self.as_tracked(id, since, |s| {
            s.sealed(s.laid_out(mem, &mut |_, _| false, since.is_some()), crc)
        })
    }

    /// What `file` makes of the snapshot with the identifiers of such a
    /// save; then the snapshot is marked as saved so.
    fn as_tracked<T>(
        &mut self,
        id: Option<u64>,
        since: Option<u64>,
        file: impl FnOnce(&Self) -> T,
    ) -> T {
        let kept = self.export_id();
        tree::set_ids(&mut self.bytes, id.unwrap_or(0), since.unwrap_or(0));
        let made = file(self);
        tree::set_ids(&mut self.bytes, id.unwrap_or(kept), 0);
        if id.is_some() {
            self.mark_clean();
            self.tracked = true;
        }
        made
    }

    /// Marks every page clean but write-or-execute ones, and the first
    /// record of each run of 512 that [`joins`] (design D1 of
    /// `smaller-diffs`): in the same pass, from the clean bits it replaces,
    /// which tell the pages written since the last tracked save.
    fn mark_clean(&mut self) {
        // The run being followed: its first record, its length, and how
        // many of its pages were written.
        let (mut first, mut len, mut written) = (0, 0, 0);
        for i in 0..self.page_count() {
            let at = self.records + i * RECORD;
            let page = self.page(i);
            let was = self.bytes[at + CLEAN_AT];
            // An aligned record starts a run, even one that continues the
            // last on the next 2 MiB of frames: a record inside a run is
            // never aligned.
            len = match joins(&page, self.bytes[at + REFERS]) {
                Some((virt, phys)) if (virt | phys) % LARGE == 0 => {
                    (first, written) = (i, 0);
                    1
                }
                Some((virt, phys)) if len > 0 && self.continues(first, len, i, virt, phys) => {
                    len + 1
                }
                _ => 0,
            };
            written += usize::from(was & 1 == 0);
            self.bytes[at + CLEAN_AT] = !page.flags.contains(PageFlags::WRITE_OR_EXEC) as u8;
            if len == ENTRIES && written >= JOIN {
                self.bytes[self.records + first * RECORD + CLEAN_AT] |= JOINED;
            }
        }
    }

    /// Whether record `i`, of a page at `virt` on frame `phys`, is the
    /// `len`th of the run from record `first`: the next address, the next
    /// frame, the same flags.
    fn continues(&self, first: usize, len: usize, i: usize, virt: u64, phys: u64) -> bool {
        let at = self.records + first * RECORD;
        let step = len as u64 * FRAME_SIZE;
        u64_at(&self.bytes, at) + step == virt
            && u64_at(&self.bytes, at + 8) + step == phys
            && self.bytes[at + 17] == self.bytes[self.records + i * RECORD + 17]
    }

    /// The export id of the cell's last tracked save, 0 if none (format
    /// version 19, design D2 of `diff-save`).
    pub fn export_id(&self) -> u64 {
        tree::ids(&self.bytes).0
    }

    /// The kind of each page's record [`laid_out`](Self::laid_out), and the
    /// bytes of the pages whose contents are in place.
    fn kinds(&self, keep: &mut impl FnMut(u64, PageSize) -> bool, diff: bool) -> (Vec<u8>, usize) {
        let mut data = 0;
        let kinds = (0..self.page_count())
            .map(|i| {
                let page = self.page(i);
                let kind = match page.data {
                    _ if diff && self.clean(i) => BASE,
                    Data::Frame(phys) if keep(phys, page.size) => 1,
                    _ => 0,
                };
                if kind == 0 {
                    data += page.size.bytes() as usize;
                }
                kind
            })
            .collect();
        (kinds, data)
    }

    /// Adds to `b` all that comes before the pages' contents, their records
    /// of `kinds`.
    fn put_head(&self, kinds: &[u8], b: &mut Vec<u8>) {
        b.extend_from_slice(&self.bytes[..self.records]);
        let mut offset = 0u64;
        for (i, &kind) in kinds.iter().enumerate() {
            let rec = &self.bytes[self.records + i * RECORD..][..RECORD];
            b.extend_from_slice(&rec[..8]);
            match kind {
                1 => b.extend_from_slice(&rec[8..16]), // the frame's address
                BASE => b.extend_from_slice(&[0; 8]),
                _ => {
                    b.extend_from_slice(&offset.to_le_bytes());
                    offset += self.page(i).size.bytes();
                }
            }
            b.extend_from_slice(&rec[16..REFERS]);
            b.extend_from_slice(&[kind, rec[CLEAN_AT] & !JOINED, 0, 0, 0, 0]);
        }
    }

    /// The snapshot's bytes with the contents of the frames it refers to in
    /// place, except those `keep` names, which stay references; with
    /// `diff`, a clean page becomes a base page record.
    fn laid_out(
        &self,
        mem: &impl PhysicalMemory,
        keep: &mut impl FnMut(u64, PageSize) -> bool,
        diff: bool,
    ) -> Vec<u8> {
        let (kinds, data) = self.kinds(keep, diff);
        let tail = &self.bytes[self.files_at()..];
        let head = self.records + kinds.len() * RECORD;
        let mut b = Vec::with_capacity(head + data + tail.len() + CHECKSUM);
        self.put_head(&kinds, &mut b);
        for (i, &kind) in kinds.iter().enumerate() {
            match self.page(i).data {
                _ if kind != 0 => {}
                Data::Bytes(data) => b.extend_from_slice(data),
                Data::Frame(phys) => {
                    let len = self.page(i).size.bytes() as usize;
                    match mem.bytes_at(phys, len) {
                        // One copy, the frame's bytes are not zeroed first.
                        Some(bytes) => b.extend_from_slice(bytes),
                        None => {
                            let at = b.len();
                            b.resize(at + len, 0);
                            mem.read_pages(phys, &mut b[at..]);
                        }
                    }
                }
            }
        }
        b.extend_from_slice(tail);
        b
    }

    /// The domain of the cell it was taken from (design D21 of
    /// `add-cell-hierarchy`), 0 for one read from bytes.
    pub fn domain(&self) -> u32 {
        self.domain
    }

    /// Makes the snapshot one of `domain` (design D21 of
    /// `add-cell-hierarchy`): it keeps referring only to the frames `keep`
    /// names (the new domain's and public ones), the contents of every
    /// other frame it refers to are copied into it, and its reference to
    /// those is given back. What it restores is unchanged.
    pub fn move_to(
        &mut self,
        domain: u32,
        mem: &impl PhysicalMemory,
        keep: &mut impl FnMut(u64, PageSize) -> bool,
    ) {
        self.domain = domain;
        if self.frames == 0 {
            return;
        }
        // Every frame kept (a delta's base pages, which are public): nothing
        // to copy.
        let mut pages = (0..self.page_count()).map(|i| self.page(i));
        if pages.all(|p| match p.data {
            Data::Frame(phys) => keep(phys, p.size),
            Data::Bytes(_) => true,
        }) {
            return;
        }
        let bytes = self.laid_out(mem, keep, false);
        let old = core::mem::replace(&mut self.bytes, bytes);
        // The sections after the pages end both, unchanged.
        self.files = self.bytes.len() - (old.len() - self.files);
        self.signals = self.bytes.len() - (old.len() - self.signals);
        self.tree = self.bytes.len() - (old.len() - self.tree);
        let records = self.records;
        let mut kept = 0;
        for i in 0..self.page_count() {
            let (was, is) = (
                &old[records + i * RECORD..],
                &self.bytes[records + i * RECORD..],
            );
            if was[REFERS] == 1 && is[REFERS] == 0 {
                let size = match was[16] {
                    1 => PageSize::Large,
                    _ => PageSize::Small,
                };
                (self.release)(u64_at(was, 8), size, self.meter.as_deref());
            }
            kept += u32::from(is[REFERS]);
        }
        self.frames = kept;
    }

    /// Bytes the snapshot takes in the kernel heap.
    pub fn heap_bytes(&self) -> usize {
        self.bytes.len()
    }

    /// Whether it refers to a frame instead of holding the page.
    pub fn refers(&self) -> bool {
        self.frames > 0
    }

    /// The bytes decoding `file`, an exported snapshot, takes besides the
    /// file, one copy at a time (checked, then restored): its files
    /// ([`Fs::decode_room`]), sockets, handles, signals and tree sections,
    /// threads and ranges; or all of it when it must be upgraded first (the
    /// upgrade moves it) and that is more; and nothing for bytes
    /// [`from_bytes`](Self::from_bytes) refuses before that.
    pub fn decode_room(file: &[u8]) -> u64 {
        if file.len() < HEADER + STATE + CHECKSUM || &file[..8] != MAGIC {
            return 0;
        }
        let bytes = &file[..file.len() - CHECKSUM];
        match u32::from_le_bytes([file[8], file[9], file[10], file[11]]) {
            VERSION => Self::sections_room(bytes, 0),
            PREVIOUS => Self::sections_room(bytes, 0).max(file.len() as u64),
            _ => 0,
        }
    }

    /// The bytes restoring its cell takes in memory at most, besides its
    /// pages: all its sections decoded, sockets and handles twice, as they are for
    /// more than one step. 0 for a cell with no files of its own, socket,
    /// handle or signal state, and [`FEW_THREADS`] at most. Allocates nothing.
    #[inline]
    pub fn restore_room(&self) -> u64 {
        self.restore_room_beside(&None)
    }

    /// [`restore_room`](Self::restore_room) of one whose files are in `whole`,
    /// if it is there ([`second`](Self::second)). What was noted of them is in
    /// both.
    #[inline]
    pub fn restore_room_beside(&self, whole: &Option<Self>) -> u64 {
        // Read first, and alone for most cells: 0 is no files of its own.
        let bare = self.file_pages == 0 && self.tree - self.sockets_at() == NO_SECTIONS;
        match bare && self.thread_count() <= FEW_THREADS {
            true => 0,
            false => self.sections_taken(whole),
        }
    }

    #[inline(never)]
    fn sections_taken(&self, whole: &Option<Self>) -> u64 {
        let threads = self.thread_count();
        let files = match self.file_pages {
            UNNOTED => Fs::decode_room(whole.as_ref().unwrap_or(self).files_bytes()),
            pages => u64::from(pages) * FRAME_SIZE,
        };
        // Copied once as they are checked.
        let threads = 2 * threads * size_of::<Thread>();
        let tree = tree::decode_room(&self.bytes[self.tree_at() + 8..]);
        files + 2 * self.handles_room() + self.signals_room() + threads as u64 + tree
    }

    /// The bytes [`handles`](Self::handles) takes in memory at most, with
    /// [`sockets`](Self::sockets), which it reads.
    pub fn handles_room(&self) -> u64 {
        rhizo_net::records_room(self.sockets_bytes()) + handles::decode_room(self.handles_bytes())
    }

    /// The bytes [`capture`](Self::capture) of `cell` takes in memory at
    /// most, besides the pages it copies and what model sessions take, with
    /// the lists the caller makes of its sockets and handles: `pages`
    /// records, `files` with their sockets, and `handles` handles besides
    /// those.
    pub fn capture_room(cell: &Cell, pages: usize, files: &Fs, handles: usize) -> u64 {
        // Twice what the capture allocates before it knows whether it copies
        // a page: that then grows into the snapshot.
        let pages = pages * 2 * RECORD + REST_AT_ONCE;
        let fixed = 2 * (HEADER + STATE + tree::ROOM + cell.threads.len() * THREAD);
        let held = (files.sockets_held() as usize + handles) * HELD_ROOM;
        // Written into a list that grows, then into the snapshot.
        let signals = cell.signals.as_ref().map_or(0, |s| 4 * s.bytes());
        (pages + fixed + held + files.encoded_len()) as u64 + signals
    }

    /// The part of [`decode_room`](Self::decode_room) that is of the
    /// sections, of `bytes` as [`validated`](Self::validated) takes them;
    /// of damaged ones, what it takes before it finds the damage.
    fn sections_room(bytes: &[u8], gap: usize) -> u64 {
        let mut room = 0;
        let mut sections = || {
            if bytes.len() < records_at(bytes) + pages_of(bytes) * RECORD {
                return None;
            }
            let threads = u32::from_le_bytes(bytes[20..24].try_into().ok()?) as u64;
            let ranges = u16::from_le_bytes([bytes[14], bytes[15]]) as u64;
            // A number and a place for each thread, and the ranges.
            room = 16 * threads + 2 * RANGE as u64 * ranges;
            let mut at = section_after(bytes, 0).ok()?.checked_sub(gap)?;
            let rooms: [fn(&[u8]) -> u64; 5] = [
                Fs::decode_room,
                rhizo_net::records_room,
                handles::decode_room,
                signals::decode_room,
                tree::decode_room,
            ];
            for of in rooms {
                let rest = bytes.get(at + 8..)?;
                let section = rest.get(..usize::try_from(u64_at(bytes, at)).ok()?)?;
                room += of(section);
                at += 8 + section.len();
            }
            Some(())
        };
        sections();
        room
    }

    /// Bytes it holds: in the kernel heap, and in the frames it refers to
    /// (change `incremental-suspend`).
    pub fn held_bytes(&self) -> u64 {
        self.bytes.len() as u64 + self.shared_bytes()
    }

    /// The frame page `index`'s record refers to, if any, and its size.
    #[inline(always)]
    fn refers_to(&self, index: usize) -> Option<(u64, PageSize)> {
        let r = &self.bytes[self.records + index * RECORD..][..RECORD];
        let size = match r[16] {
            1 => PageSize::Large,
            _ => PageSize::Small,
        };
        (r[REFERS] == 1).then(|| (u64_at(r, 8), size))
    }

    /// Bytes of the frames it refers to (not those it gave back).
    pub fn shared_bytes(&self) -> u64 {
        (0..self.page_count())
            .filter(|&i| self.bytes[self.records + i * RECORD + REFERS] == 1)
            .map(|i| self.page(i).size.bytes())
            .sum()
    }

    /// Validates `bytes`, the exported form of a snapshot, for `machine`:
    /// its header, then its checksum (computed by `crc`, a [`Crc32c`]), then
    /// everything it holds. A delta file is refused (`NoBase`): it loads
    /// only against its base ([`from_bytes_on`](Self::from_bytes_on)).
    pub fn from_bytes(bytes: Vec<u8>, machine: Machine, crc: Crc32c) -> Result<Self, FormatError> {
        Self::from_bytes_on(bytes, machine, crc, |_| None::<&Snapshot>, |_, _, _| {})
    }

    /// [`from_bytes`](Self::from_bytes) for a file that may be a delta
    /// (version 16, design D4 of `add-cell-modules`): `base` gives the
    /// loaded module of the base digest the file names, `None` if there
    /// is none (refused, `NoBase`). Each base page record then refers to
    /// the base's frame at its address, shared once more and given back
    /// through `release` when the snapshot is dropped, or, where the base
    /// maps that page otherwise, holds a copy of its contents. What it
    /// restores is the full file the delta was made of.
    pub fn from_bytes_on<B: Base>(
        bytes: Vec<u8>,
        machine: Machine,
        crc: Crc32c,
        base: impl FnOnce(&[u8; 64]) -> Option<B>,
        release: Release,
    ) -> Result<Self, FormatError> {
        Self::from_summed(bytes, None, machine, crc, base, release)
    }

    /// [`from_bytes_on`](Self::from_bytes_on) for bytes whose checksum, that
    /// of all but the last four, may be known: `sum`.
    fn from_summed<B: Base>(
        mut bytes: Vec<u8>,
        mut sum: Option<u32>,
        machine: Machine,
        crc: Crc32c,
        base: impl FnOnce(&[u8; 64]) -> Option<B>,
        release: Release,
    ) -> Result<Self, FormatError> {
        if bytes.len() < HEADER + STATE + CHECKSUM {
            return Err(FormatError::Truncated);
        }
        if previous(&bytes)? {
            bytes = upgrade(bytes, crc)?;
            sum = None;
        }
        on_machine(&bytes, machine)?;
        let end = bytes.len() - CHECKSUM;
        let sum = sum.unwrap_or_else(|| crc(&bytes[..end]));
        if bytes[end..] != sum.to_le_bytes() {
            return Err(FormatError::Checksum);
        }
        bytes.truncate(end);
        if bytes.len() < HEADER + STATE {
            return Err(FormatError::Truncated);
        }
        Self::validated(bytes, 0, machine, base, release)
    }

    /// Validates `bytes`, a file of this version for `machine` without its
    /// checksum, which was right, and without the first `gap` bytes of its
    /// pages: 0, or all of them ([`pieces`]).
    fn validated<B: Base>(
        bytes: Vec<u8>,
        gap: usize,
        machine: Machine,
        base: impl FnOnce(&[u8; 64]) -> Option<B>,
        release: Release,
    ) -> Result<Self, FormatError> {
        let mut snapshot = Self {
            bytes,
            frames: 0,
            meter: None,
            release,
            records: 0,
            origin: 0,
            domain: 0,
            files: 0,
            signals: 0,
            tree: 0,
            file_pages: UNNOTED,
            gives: false,
            tracked: false,
            program: None,
        };
        let pages = snapshot.page_count();
        // Counts are 32-bit: these products cannot overflow a 64-bit usize.
        let records = snapshot.ranges_at() + snapshot.range_count() * RANGE;
        snapshot.records = records;
        let data_start = records + pages * RECORD;
        if snapshot.bytes.len() < data_start {
            return Err(FormatError::Truncated);
        }
        snapshot.check_threads(machine)?;
        // The kernel maps from these on without looking again.
        let State {
            brk_start,
            brk,
            mmap_next,
            ..
        } = snapshot.state();
        let heap = USER_START <= brk_start
            && brk_start <= brk
            && (brk == brk_start || brk <= MMAP_BASE)
            && brk <= USER_END;
        if !heap || !(MMAP_BASE..=KV_BASE).contains(&mmap_next) {
            return Err(FormatError::BadState);
        }
        if WxRanges::from_ranges(snapshot.range_list()).is_none() {
            return Err(FormatError::BadRanges);
        }
        let mut expected_offset = 0u64;
        let mut prev_end = 0u64;
        // The first base page record, if any.
        let mut based = None;
        for index in 0..pages {
            let rec = records + index * RECORD;
            let b = &snapshot.bytes;
            let (virt, offset, size, flags) =
                (u64_at(b, rec), u64_at(b, rec + 8), b[rec + 16], b[rec + 17]);
            let bad = FormatError::BadPage { index };
            let size = match size {
                0 => PageSize::Small,
                1 => PageSize::Large,
                _ => return Err(bad),
            };
            // A base page record holds no data: offset 0.
            let kind = b[rec + REFERS];
            let data = match kind {
                0 => expected_offset,
                BASE => 0,
                _ => return Err(bad),
            };
            if decode_flags(flags).is_none()
                || b[rec + REFERS + 1..rec + RECORD] != [0; 5]
                || !virt.is_multiple_of(size.bytes())
                || virt < prev_end.max(USER_START)
                || virt
                    .checked_add(size.bytes())
                    .is_none_or(|end| end > USER_END)
                || offset != data
            {
                return Err(bad);
            }
            prev_end = virt + size.bytes();
            match kind {
                0 => expected_offset += size.bytes(),
                _ => {
                    based.get_or_insert(index);
                }
            }
        }
        let files_at = data_start as u64 + expected_offset - gap as u64;
        let len = snapshot.bytes.len() as u64;
        if len < files_at + 8 {
            return Err(FormatError::Truncated);
        }
        let sockets_at = u64_at(&snapshot.bytes, files_at as usize)
            .checked_add(files_at + 8)
            .ok_or(FormatError::Truncated)?;
        if len < sockets_at.saturating_add(8) {
            return Err(FormatError::Truncated);
        }
        let handles_at = u64_at(&snapshot.bytes, sockets_at as usize)
            .checked_add(sockets_at + 8)
            .ok_or(FormatError::Truncated)?;
        if len < handles_at.saturating_add(8) {
            return Err(FormatError::Truncated);
        }
        let signals_at = u64_at(&snapshot.bytes, handles_at as usize)
            .checked_add(handles_at + 8)
            .ok_or(FormatError::Truncated)?;
        if len < signals_at.saturating_add(8) {
            return Err(FormatError::Truncated);
        }
        let tree_at = u64_at(&snapshot.bytes, signals_at as usize)
            .checked_add(signals_at + 8)
            .ok_or(FormatError::Truncated)?;
        if len < tree_at.saturating_add(8)
            || len - tree_at - 8 != u64_at(&snapshot.bytes, tree_at as usize)
        {
            return Err(FormatError::Truncated);
        }
        let section = &snapshot.bytes[tree_at as usize + 8..];
        tree::decode(section).ok_or(FormatError::BadTree)?;
        // A diff names its base by id or by digest, never both.
        if tree::ids(section).1 != 0 && tree::base(section).is_some() {
            return Err(FormatError::BadTree);
        }
        snapshot.files = files_at as usize;
        snapshot.signals = signals_at as usize;
        snapshot.tree = tree_at as usize;
        match (tree::base(&snapshot.bytes[tree_at as usize + 8..]), based) {
            (None, None) => {}
            (None, Some(index)) => return Err(FormatError::BadPage { index }),
            (Some(digest), _) => {
                let mut base = base(&digest).ok_or(FormatError::NoBase)?;
                snapshot.resolve(&mut base)?;
            }
        }
        let fs = Fs::decode(snapshot.files_bytes()).map_err(|_| FormatError::BadFiles)?;
        let records = rhizo_net::decode_records(snapshot.sockets_bytes())
            .map_err(|_| FormatError::BadSockets)?;
        // Each record is held by exactly one description.
        let mut held = alloc::vec![false; records.len()];
        for i in fs.sockets() {
            match held.get_mut(i as usize) {
                Some(h) if !*h => *h = true,
                _ => return Err(FormatError::BadSockets),
            }
        }
        if held.contains(&false) {
            return Err(FormatError::BadSockets);
        }
        for index in 0..snapshot.thread_count() {
            let w = |i: usize| u64_at(&snapshot.bytes, thread_at(index) + i * 8);
            if w(2) == 4 && !fs.is_received(w(3) as u32) {
                return Err(FormatError::BadThread { index });
            }
        }
        let page = |virt| snapshot.has_page(virt);
        handles::decode(
            snapshot.handles_bytes(),
            &records,
            fs.detached().len(),
            page,
        )
        .ok_or(FormatError::BadHandles)?;
        if snapshot.has_signals() {
            let tid = |i: usize| u64_at(&snapshot.bytes, thread_at(i)) as u32;
            let mut tids: Vec<u32> = (0..snapshot.thread_count()).map(tid).collect();
            tids.sort_unstable();
            let known = |tid: u32| tids.binary_search(&tid).is_ok();
            signals::decode(snapshot.signals_bytes(), machine, known)
                .ok_or(FormatError::BadSignals)?;
        }
        Ok(snapshot)
    }

    fn u32_at(&self, at: usize) -> usize {
        u32::from_le_bytes([
            self.bytes[at],
            self.bytes[at + 1],
            self.bytes[at + 2],
            self.bytes[at + 3],
        ]) as usize
    }

    fn page_count(&self) -> usize {
        self.u32_at(16)
    }

    /// Index of the first page record at address `virt` or past it (records
    /// are sorted by address).
    pub fn first_from(&self, virt: u64) -> usize {
        let (mut lo, mut hi) = (0, self.page_count());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match u64_at(&self.bytes, self.records() + mid * RECORD) < virt {
                true => lo = mid + 1,
                false => hi = mid,
            }
        }
        lo
    }

    /// Whether a page record is at address `virt`.
    fn has_page(&self, virt: u64) -> bool {
        let i = self.first_from(virt);
        i < self.page_count() && u64_at(&self.bytes, self.records() + i * RECORD) == virt
    }

    fn thread_count(&self) -> usize {
        self.u32_at(20)
    }

    fn range_count(&self) -> usize {
        u16::from_le_bytes([self.bytes[14], self.bytes[15]]) as usize
    }

    /// Where the write-or-execute ranges start.
    fn ranges_at(&self) -> usize {
        HEADER + STATE + self.thread_count() * THREAD
    }

    /// Where the page records start.
    fn records(&self) -> usize {
        self.records
    }

    /// The write-or-execute ranges as stored (the size was checked).
    fn range_list(&self) -> Vec<(u64, u64)> {
        let at = self.ranges_at();
        (0..self.range_count())
            .map(|i| {
                (
                    u64_at(&self.bytes, at + i * RANGE),
                    u64_at(&self.bytes, at + i * RANGE + 8),
                )
            })
            .collect()
    }

    /// The cell's write-or-execute ranges (design D7 of `node-jit`) and
    /// wipe ranges (design D22 of `add-cell-hierarchy`).
    pub fn wx(&self) -> WxRanges {
        // Validated by `from_bytes` or written by `capture`.
        let wx = if self.range_count() == 0 {
            WxRanges::default()
        } else {
            WxRanges::from_ranges(self.range_list()).unwrap_or_default()
        };
        let wiped = tree::wiped(&self.bytes[self.tree_at() + 8..]);
        if wiped.is_empty() {
            return wx;
        }
        wx.with_wiped(wiped).unwrap_or_default()
    }

    /// Validates the threads (`from_bytes`; the size was checked).
    fn check_threads(&self, machine: Machine) -> Result<(), FormatError> {
        let next_tid = u64_at(&self.bytes, HEADER + 24);
        if self.thread_count() == 0 {
            return Err(FormatError::BadThread { index: 0 });
        }
        // The first thread whose identifier an earlier one has, found by
        // sorting: comparing every pair is quadratic in a count only the
        // file's size bounds.
        let first = |index: usize| u64_at(&self.bytes, HEADER + STATE + index * THREAD);
        let tid_of = |index: usize| first(index) & u64::from(u32::MAX);
        let mut by_tid: Vec<(u64, usize)> =
            (0..self.thread_count()).map(|i| (tid_of(i), i)).collect();
        by_tid.sort_unstable();
        let repeated = by_tid
            .windows(2)
            .filter(|w| w[0].0 == w[1].0)
            .map(|w| w[1].1)
            .min();
        for index in 0..self.thread_count() {
            let w = |i: usize| u64_at(&self.bytes, HEADER + STATE + index * THREAD + i * 8);
            let (tid, kind, addr, bitset, time) = (tid_of(index), w(2), w(3), w(4), w(5));
            let wait_ok = match kind {
                0 | 3 => addr == 0 && bitset == 0,
                1 => addr == 0 && bitset == 0 && time != NO_DEADLINE,
                2 => {
                    addr.is_multiple_of(4)
                        && addr < USER_END
                        && bitset != 0
                        && bitset <= u32::MAX as u64
                }
                // Its mount point is checked with the files.
                4 => addr <= u32::MAX as u64 && bitset == 0,
                _ => false,
            };
            if !wait_ok
                || first(index) >> 32 > DONE_MAX
                || tid == 0
                || tid >= next_tid
                || next_tid > 1 << 31
                || repeated == Some(index)
            {
                return Err(FormatError::BadThread { index });
            }
            // Registers that would fault in the kernel on entry: a program
            // counter (or, on x86_64, a thread pointer) outside the cell's
            // addresses, or reserved MXCSR bits. MXCSR is bytes 24-27 of the
            // FXSAVE image (bits 16-31 reserved); bytes 28-31 are
            // MXCSR_MASK, which FXSAVE fills and FXRSTOR ignores.
            let (pc, tls, mxcsr) = (w(6), w(39), w(41 + 3) as u32);
            let x86 = machine == Machine::X86_64;
            if pc >= USER_END || x86 && (tls >= USER_END || mxcsr >> 16 != 0) {
                return Err(FormatError::BadState);
            }
        }
        Ok(())
    }

    /// The cell's plain state besides its threads.
    pub fn state(&self) -> State {
        let s = record::<STATE>(&self.bytes, HEADER);
        let w = |i: usize| s.u64(i * 8);
        State {
            brk_start: w(0),
            brk: w(1),
            mmap_next: w(2),
            quota: Quota {
                memory: w(4),
                cpu_ns: w(5),
                files: w(7) as u32,
                sockets: (w(7) >> 32) as u32,
            },
            cpu_ns: w(6),
        }
    }

    /// Lowers the cell's quotas to at most `most`, field by field: a
    /// snapshot from outside never gets more than the host gives a new cell
    /// (spec `isolation`, design D4 of `snapshots-on-disk`).
    pub fn cap_quota(&mut self, most: Quota) {
        let q = self.state().quota;
        self.set_quota(Quota {
            memory: q.memory.min(most.memory),
            cpu_ns: q.cpu_ns.min(most.cpu_ns),
            files: q.files.min(most.files),
            sockets: q.sockets.min(most.sockets),
        });
    }

    /// Sets the cell's quotas to `q`: a snapshot from outside that the host
    /// places under a parent gets the limits of its placement, never those
    /// its bytes claim (design D13 of `add-cell-hierarchy`).
    pub fn set_quota(&mut self, q: Quota) {
        let words = [
            (4, q.memory),
            (5, q.cpu_ns),
            (7, q.files as u64 | (q.sockets as u64) << 32),
        ];
        for (i, v) in words {
            let at = HEADER + i * 8;
            self.bytes[at..at + 8].copy_from_slice(&v.to_le_bytes());
        }
    }

    /// Sets the CPU time the cell used to `ns`: the host may have moved it
    /// since, and paid for it.
    pub fn set_cpu_used(&mut self, ns: u64) {
        let at = HEADER + 6 * 8;
        self.bytes[at..at + 8].copy_from_slice(&ns.to_le_bytes());
    }

    /// The cell's threads, their deadlines taken as time left after
    /// monotonic time `now`. One waiting for a commit names, for its mount,
    /// the mount point ([`Fs::sync_again`]). Not inlined: a resume, which is
    /// its only caller in the kernel, would then move them once more (about
    /// 120 instructions).
    #[inline(never)]
    pub fn threads(&self, now: u64) -> Threads {
        let thread = |index: usize| {
            let t = record::<THREAD>(&self.bytes, thread_at(index));
            let w = |i: usize| t.u64(i * 8);
            let until = |left: u64| (left != NO_DEADLINE).then(|| now.saturating_add(left));
            let wait = match w(2) {
                1 => Wait::Sleep(until(w(5)).unwrap_or(now)),
                2 => Wait::Futex {
                    addr: w(3),
                    bitset: w(4) as u32,
                    until: until(w(5)),
                },
                3 => Wait::Io { until: until(w(5)) },
                4 => Wait::Commit {
                    result: w(5) as i64,
                    mount: w(3) as u32,
                    number: u64::MAX,
                },
                _ => Wait::Ready,
            };
            let mut regs = Registers {
                pc: w(6),
                sp: w(7),
                tls: w(39),
                flags: w(40),
                ..Registers::default()
            };
            for (i, g) in regs.gpr.iter_mut().enumerate() {
                *g = w(8 + i);
            }
            for (i, f) in regs.fp.0.iter_mut().enumerate() {
                *f = w(41 + i);
            }
            Thread {
                tid: w(0) as u32,
                regs,
                clear_tid: w(1),
                wait,
                done: (w(0) >> 32) as u32,
            }
        };
        let next_tid = u64_at(&self.bytes, HEADER + 24) as u32;
        // Validated by `from_bytes` or written by `capture`: never empty.
        Threads::from_parts((0..self.thread_count()).map(thread).collect(), next_tid)
            .unwrap_or_else(|| Threads::new(Thread::new(1, Registers::default())))
    }

    /// The deadlines of the calls on descriptors the threads make again
    /// (thread, deadline), taken as time left after monotonic time `now`.
    pub fn deadlines(&self, now: u64) -> Vec<(u32, u64)> {
        (0..self.thread_count())
            .filter_map(|index| {
                // The words read here are the first six.
                let t = record::<48>(&self.bytes, thread_at(index));
                let w = |i: usize| t.u64(i * 8);
                let calls = matches!(w(2), 0 | 3) && w(5) != NO_DEADLINE;
                calls.then(|| (w(0) as u32, now.saturating_add(w(5))))
            })
            .collect()
    }

    /// Where the files section starts (its length).
    fn files_at(&self) -> usize {
        self.files
    }

    /// The kernel notes whether the files captured are the tree every cell
    /// given none starts with, unchanged, `plain`: a resume shares that tree
    /// without reading [`files_bytes`](Self::files_bytes); of others, what
    /// they take decoded ([`restore_room`](Self::restore_room)). Lost with the
    /// bytes: a snapshot read from bytes compares them.
    pub fn mark_files(&mut self, plain: bool) {
        let pages = match plain {
            true => 0,
            false => Fs::decode_room(self.files_bytes()).div_ceil(FRAME_SIZE),
        };
        self.file_pages = u16::try_from(pages).unwrap_or(UNNOTED);
    }

    /// Whether [`mark_files`](Self::mark_files) said `plain`.
    pub fn plain_files(&self) -> bool {
        self.file_pages == 0
    }

    /// The encoded file system (after the page data and its length).
    pub fn files_bytes(&self) -> &[u8] {
        let at = self.files_at();
        &self.bytes[at + 8..at + 8 + u64_at(&self.bytes, at) as usize]
    }

    /// Where the sockets section starts (its length).
    fn sockets_at(&self) -> usize {
        let at = self.files_at();
        at + 8 + u64_at(&self.bytes, at) as usize
    }

    /// The encoded socket records (after the file system and their length).
    fn sockets_bytes(&self) -> &[u8] {
        let at = self.sockets_at();
        &self.bytes[at + 8..at + 8 + u64_at(&self.bytes, at) as usize]
    }

    /// Where the handles section starts (its length).
    fn handles_at(&self) -> usize {
        let at = self.sockets_at();
        at + 8 + u64_at(&self.bytes, at) as usize
    }

    /// The encoded handles section (after its length).
    fn handles_bytes(&self) -> &[u8] {
        &self.bytes[self.handles_at() + 8..self.signals]
    }

    /// The encoded signals section (after its length).
    fn signals_bytes(&self) -> &[u8] {
        &self.bytes[self.signals + 8..self.tree]
    }

    /// Whether the cell had signal state (most have none, and then need
    /// nothing decoded).
    #[inline]
    pub fn has_signals(&self) -> bool {
        self.signals + 8 != self.tree
    }

    /// The bytes [`signal_state`](Self::signal_state) takes in memory at
    /// most, 0 without signal state.
    pub fn signals_room(&self) -> u64 {
        match self.has_signals() {
            true => signals::decode_room(self.signals_bytes()),
            false => 0,
        }
    }

    /// The signal state recorded, for the cell [`cell`](Self::cell) makes at
    /// `now`. Apart from `cell`, out of the way of the cells without any
    /// ([`has_signals`](Self::has_signals)).
    #[cold]
    #[inline(never)]
    pub fn signal_state(&self, now: u64) -> SignalState {
        let (signals, left) = self.signals();
        SignalState {
            signals: signals.unwrap_or_else(Signals::boxed),
            alarm: match left {
                u64::MAX => u64::MAX,
                left => now.saturating_add(left).min(u64::MAX - 1),
            },
        }
    }

    /// The cell's signal state, and its timer's time left in ns (`u64::MAX`:
    /// not armed).
    fn signals(&self) -> (Option<Box<Signals>>, u64) {
        // Validated by `from_bytes` or written by `capture`.
        signals::decode(self.signals_bytes(), self.machine(), |_| true).unwrap_or((None, u64::MAX))
    }

    fn machine(&self) -> Machine {
        match u16::from_le_bytes([self.bytes[12], self.bytes[13]]) {
            62 => Machine::X86_64,
            _ => Machine::Aarch64,
        }
    }

    /// Posts `notices`, signals the host held for the cell while it was
    /// suspended, into the state recorded (design D11 of `add-signals`), as
    /// they are posted into a live cell: ignored ones and those for a
    /// thread it does not have are dropped. Whoever restores the cell wakes
    /// the threads they interrupt. The tree section moves; no page does.
    /// Returns the bytes the state then takes more in the memory of the cell
    /// restored; `None`, changing nothing, without memory for the bytes
    /// added here, asked for exactly: the snapshot may hold every page of
    /// the cell.
    #[must_use]
    pub fn post_signals(&mut self, notices: &[Notice]) -> Option<u64> {
        let (signals, left) = self.signals();
        let was = signals.as_ref().map_or(0, |s| s.bytes());
        let mut signals = signals.unwrap_or_else(Signals::boxed);
        for n in notices {
            let known = |i| u64_at(&self.bytes, thread_at(i)) as u32 == n.tid;
            if n.tid == 0 || (0..self.thread_count()).any(known) {
                // The host holds no real-time signal: none is refused.
                let _ = signals.post(n.sig, n.tid, n.info);
            }
        }
        if signals.is_default() {
            return Some(0);
        }
        let mut section = Vec::new();
        signals::encode(Some(&signals), left, &mut section);
        let old = self.signals..self.tree;
        let more = section.len().saturating_sub(old.len());
        self.bytes.try_reserve_exact(more).ok()?;
        self.tree = self.signals + section.len();
        self.bytes.splice(old, section);
        Some(signals.bytes() - was)
    }

    /// The bytes [`post_signals`](Self::post_signals) of `notices` signals
    /// takes at most: the snapshot moved, the state decoded and written.
    pub fn post_room(&self, notices: usize) -> u64 {
        let state = Signals::BYTES + self.signals_room();
        self.bytes.len() as u64 + 4 * (state + notices as u64 * Signals::THREAD_BYTES)
    }

    /// Whether the cell held a handle or a model session (most cells hold
    /// none, and then need nothing decoded).
    pub fn has_handles(&self) -> bool {
        self.handles_bytes() != [0; 8]
    }

    /// The handles the cell held and the messages kept with them (format
    /// version 12, design D13 of `add-cell-hierarchy`). They carry no
    /// authority: the kernel decides what each comes back as.
    pub fn handles(&self) -> Handles {
        // Validated by `from_bytes` or written by `capture`.
        handles::decode(self.handles_bytes(), &self.sockets(), usize::MAX, |_| true)
            .unwrap_or_default()
    }

    /// Records `h` in place of the handles [`capture`](Self::capture)
    /// wrote: a bundle adds the links of the channels between its members
    /// and their messages. The sections after it move; no page does.
    /// `false`, changing nothing, without memory for the bytes added, asked
    /// for exactly: the snapshot may hold every page of the cell. A section
    /// no longer than the old one asks for none.
    #[must_use]
    pub fn set_handles(&mut self, h: &Handles) -> bool {
        let old = self.handles_at()..self.signals;
        self.replace(old, handles::encoded_len(h), |b| handles::encode(h, b))
    }

    /// Records `fs` in place of the files [`capture`](Self::capture)
    /// wrote: a viewer's live mounts exported as snapshot views (`rhizo
    /// save --with-views`, design D11 of `add-cell-hierarchy`). The
    /// sections after it move; no page does. `false`, changing nothing,
    /// without memory for the bytes added, as
    /// [`set_handles`](Self::set_handles).
    #[must_use]
    pub fn set_files(&mut self, fs: &Fs) -> bool {
        let old = self.files_at()..self.sockets_at();
        let done = self.replace(old, 8 + fs.encoded_len(), |b| {
            let at = b.len();
            b.extend_from_slice(&[0; 8]);
            fs.encode(b);
            // What was written, as in `capture`.
            let written = (b.len() - at - 8) as u64;
            b[at..at + 8].copy_from_slice(&written.to_le_bytes());
        });
        if done {
            self.file_pages = UNNOTED;
        }
        done
    }

    /// Puts the `len` bytes `write` appends in place of `old`, a section
    /// before the signals section. `false`, changing nothing, without memory
    /// for the bytes added.
    fn replace(
        &mut self,
        old: core::ops::Range<usize>,
        len: usize,
        write: impl FnOnce(&mut Vec<u8>),
    ) -> bool {
        let more = len.saturating_sub(old.len());
        if self.bytes.try_reserve_exact(more).is_err() {
            return false;
        }
        let (at, end) = (old.start, self.bytes.len() - old.len());
        let (signals, tree) = (self.signals - old.end, self.tree - old.end);
        self.bytes.drain(old);
        // Written last, where there is room, then moved to its place.
        write(&mut self.bytes);
        let written = self.bytes.len() - end;
        self.bytes[at..].rotate_right(written);
        self.signals = at + written + signals;
        self.tree = at + written + tree;
        true
    }

    /// Where the tree section starts (its length).
    fn tree_at(&self) -> usize {
        self.tree
    }

    /// The cell's place in the tree, policies, copy generation, sticky bit
    /// and wipe ranges (format version 11).
    pub fn tree(&self) -> TreeState {
        // Validated by `from_bytes` or written by `capture`.
        tree::decode(&self.bytes[self.tree_at() + 8..]).unwrap_or_else(|| TreeState {
            spec: rhizo_cap::Spec::default(),
            pid: 0,
            generation: UNKNOWN_GENERATION,
            exposed: true,
            wiped: Vec::new(),
            cpu: rhizo_cell::cpu::Seen::default(),
        })
    }

    /// Records `spec`, the policies and limits of the cell's node, in place
    /// of the defaults [`capture`](Self::capture) wrote. The section is
    /// last: no page moves.
    pub fn set_tree(&mut self, spec: &rhizo_cap::Spec) {
        let state = TreeState {
            spec: spec.clone(),
            ..self.tree()
        };
        // In place: `capture` left room for the largest section without a
        // module policy; a module policy grows it by what it needs.
        self.bytes.truncate(self.tree_at());
        tree::encode(&state, &mut self.bytes);
    }

    /// The cell's CPU profile, with the features it was allowed to see
    /// when recorded (format version 18, design D4 of `add-cpu-profile`),
    /// read in place.
    pub fn cpu(&self) -> rhizo_cell::cpu::Seen {
        tree::cpu(&self.bytes[self.tree_at()..])
    }

    /// The name of the cell's CPU profile alone, read from one byte: what
    /// a resume on the host that took the snapshot needs.
    pub fn cpu_name(&self) -> rhizo_cell::cpu::Name {
        tree::cpu_name(&self.bytes)
    }

    /// Records `cpu`, the cell's profile resolved against this host, in
    /// place of the unrecorded one [`capture`](Self::capture) wrote. The
    /// section is last and its `cpu` part fixed: nothing moves.
    pub fn set_cpu(&mut self, cpu: rhizo_cell::cpu::Seen) {
        tree::set_cpu(&mut self.bytes, cpu);
    }

    /// What a cell loaded from these bytes may have under a parent whose
    /// egress, ceiling and module policy are `egress`, `ceiling` and
    /// `modules` (the host's choice for a root) and whose budget leaves
    /// `most` (spec `snapshots`, loaded snapshots hold no authority): its
    /// egress, ceiling and module policy intersected with those, opening
    /// of the deny floor what `egress` does (the bytes never say it), its
    /// limits at most `most`, no CPU set; its label, CPU weight and cap and
    /// its policy for when its parent ends as written.
    pub fn placed(
        &self,
        egress: &rhizo_cap::Egress,
        ceiling: &rhizo_cap::Egress,
        modules: &rhizo_cap::modules::Policy,
        most: rhizo_cap::Limits,
    ) -> Result<rhizo_cap::Spec, rhizo_cap::Error> {
        let spec = self.tree().spec;
        let l = spec.limits;
        let own = spec.ceiling.as_ref().unwrap_or(&spec.egress);
        Ok(rhizo_cap::Spec {
            limits: rhizo_cap::Limits {
                memory: l.memory.min(most.memory),
                cpu_ns: l.cpu_ns.min(most.cpu_ns),
                sockets: l.sockets.min(most.sockets),
                cells: l.cells.min(most.cells),
            },
            ceiling: Some(own.intersect(ceiling)?),
            egress: spec.egress.intersect(egress)?.opened_by(egress)?,
            modules: spec.modules.intersect(modules)?,
            cpus: 0,
            ..spec
        })
    }

    /// Whether the cell had sockets (most resumed cells have none, and then
    /// need no records decoded).
    pub fn has_sockets(&self) -> bool {
        self.sockets_bytes() != [0; 4]
    }

    /// The records of the cell's sockets, in the order its descriptors
    /// refer to them. A snapshot from bytes names no parked socket, whatever
    /// they say: only the cell suspended here takes back what it parked
    /// (design D1 of `loaded-cells-own-nothing`).
    pub fn sockets(&self) -> Vec<Record> {
        // Validated by `from_bytes` or written by `capture`.
        let mut records = rhizo_net::decode_records(self.sockets_bytes()).unwrap_or_default();
        if self.origin == 0 {
            records.iter_mut().for_each(|r| r.parked = None);
        }
        records
    }

    /// The cell's file system, open descriptors and working directory.
    pub fn files(&self) -> Fs {
        // Validated by `from_bytes` or written by `capture`.
        Fs::decode_trusted(self.files_bytes()).unwrap_or_default()
    }

    /// The file its cell was started from, by its number in
    /// [`files`](Self::files), if known.
    pub fn program(&self) -> Option<rhizo_fs::Ino> {
        self.program
    }

    /// Its cell has all but its pages by now: gives back its files, sockets,
    /// handles and signals, which read as none from then on, if that is
    /// worth its cost (design D3 of `resume-files-once`). The tree section
    /// stays: pages still to restore ask it what is wiped.
    pub fn forget_sections(&mut self) {
        const NONE: usize = 8 + NO_SECTIONS;
        let (files, tree) = (self.files, self.tree);
        if tree - files < WORTH_FORGETTING {
            return;
        }
        self.bytes.copy_within(tree.., files + NONE);
        self.bytes[files..files + NONE].fill(0);
        self.bytes[files + 8] = 4;
        self.bytes[files + 20] = 8;
        self.bytes
            .truncate(self.bytes.len() - (tree - files - NONE));
        (self.signals, self.tree) = (files + NONE - 8, files + NONE);
        // At least a page, so that a block of whole pages stays one, which
        // the kernel's heap shortens in place.
        self.bytes.shrink_to(FRAME_SIZE as usize);
    }

    /// Number of pages.
    pub fn pages(&self) -> usize {
        self.page_count()
    }

    /// Page `index` (records were validated by `from_bytes` or written by
    /// `capture`).
    pub fn page(&self, index: usize) -> Page<'_> {
        let r = record::<RECORD>(&self.bytes, self.records() + index * RECORD);
        let size = if r.u8(16) == 1 {
            PageSize::Large
        } else {
            PageSize::Small
        };
        // A frame given back still reads as where the page is.
        let data = if matches!(r.u8(REFERS), 1 | GIVEN) {
            Data::Frame(r.u64(8))
        } else {
            let start = self.records() + self.page_count() * RECORD + r.u64(8) as usize;
            Data::Bytes(&self.bytes[start..start + size.bytes() as usize])
        };
        Page {
            virt: r.u64(0),
            size,
            flags: decode_flags(r.u8(17)).unwrap_or(PageFlags::USER),
            data,
        }
    }

    /// Whether page `index` is unchanged since the cell's last tracked save
    /// (change `diff-save`): restored read-only with the clean mark,
    /// writable on first write. Read apart from [`page`](Self::page), which
    /// every lookup calls.
    pub fn clean(&self, index: usize) -> bool {
        self.bytes[self.records() + index * RECORD + CLEAN_AT] & 1 != 0
    }

    /// Index of the page containing user address `addr`, if any.
    pub fn find(&self, addr: u64) -> Option<usize> {
        let (mut lo, mut hi) = (0, self.page_count());
        while lo < hi {
            let mid = (lo + hi) / 2;
            let p = self.page(mid);
            if addr < p.virt {
                hi = mid;
            } else if addr >= p.virt + p.size.bytes() {
                lo = mid + 1;
            } else {
                return Some(mid);
            }
        }
        None
    }

    /// Makes [`restore_page`](Self::restore_page) give back the frames the
    /// snapshot alone holds instead of sharing them (design D3 of
    /// `incremental-suspend`): for a caller that restores it once and drops
    /// it, never exporting or moving it after a page is restored.
    pub fn give_back(&mut self) {
        self.gives = true;
    }

    /// Maps page `index` into `pt`. After [`give_back`](Self::give_back), a
    /// frame the snapshot alone refers to is given back: mapped with the page's own permissions, counted by
    /// `frames` ([`Frames::adopt`]), the snapshot's reference becoming the
    /// mapping's (design D3 of `incremental-suspend`). A frame another
    /// holder shares when it is mapped (as one uncounted past the quota)
    /// is shared once more, copy-on-write if the page is writable, so no
    /// write of the restored cell reaches the other holder. If a family of
    /// forks counts it, it goes to the cell with the snapshot's reference
    /// instead, copy-on-write as well. Any other page
    /// goes into a fresh frame holding its contents (as does a shared one
    /// whose count is full). A 2 MiB page comes back as 512 pages of 4 KiB
    /// when no 2 MiB run of frames is free (as when it was first mapped),
    /// all of them or none: a part left mapped would keep the rest out for
    /// good. A page is restored once: one whose frame was given back or
    /// [given up](Self::give_up) is refused as mapped already, for the frame
    /// is not the snapshot's any more.
    pub fn restore_page<F: EntryFormat>(
        &mut self,
        index: usize,
        pt: &PageTable<F>,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> Result<(), MapError> {
        let page = self.page(index);
        // A clean page is mapped read-only with the clean mark: its first
        // write makes it writable and not clean (design D1 of `diff-save`).
        // A clean read-only page keeps its flags, with the kept mark
        // (design D2 of `smaller-diffs`).
        let flags = match self.tracked && self.clean(index) {
            true if page.flags.is_writable() => {
                PageFlags::USER | PageFlags::NO_EXECUTE | PageFlags::CLEAN
            }
            true => page.flags | PageFlags::KEPT,
            false => page.flags,
        };
        if self.gives && self.bytes[self.records + index * RECORD + REFERS] == GIVEN {
            return Err(MapError::AlreadyMapped(page.virt));
        }
        // One a family counts goes from the snapshot to the cell with its
        // reference, shared or not: counted once at any time.
        if let Data::Frame(phys) = page.data
            && self.gives
            && let shared = frames.is_shared(phys, page.size)
            && (!shared || self.meter.is_some())
            && frames.adopt(phys, page.size)
        {
            let flags = match shared && flags.is_writable() {
                true => flags | PageFlags::COPY_ON_WRITE,
                false => flags,
            };
            if let Err(e) = pt.map(
                mem,
                &mut || frames.alloc(),
                page.virt,
                phys,
                page.size,
                flags,
            ) {
                frames.unadopt(phys, page.size);
                return Err(e);
            }
            if let Some(meter) = &self.meter
                && !frames.is_kept(phys)
            {
                meter.hand_over(quota::count(page.size), 0);
            }
            let at = self.records + index * RECORD + REFERS;
            self.bytes[at] = GIVEN;
            self.frames -= 1;
            return Ok(());
        }
        if let Data::Frame(phys) = page.data
            && frames.try_share(phys, page.size)
        {
            let flags = match flags.is_writable() {
                true => flags | PageFlags::COPY_ON_WRITE,
                false => flags,
            };
            return pt
                .map(
                    mem,
                    &mut || frames.alloc(),
                    page.virt,
                    phys,
                    page.size,
                    flags,
                )
                .inspect_err(|_| frames.free(phys, page.size));
        }
        let large = match page.size {
            PageSize::Large => frames.alloc_large(),
            _ => None,
        };
        if large.is_none() && page.size == PageSize::Large {
            return restore_in_small_pages(&page, flags, pt, mem, frames);
        }
        let phys = large
            .or_else(|| frames.alloc())
            .ok_or(MapError::OutOfFrames)?;
        copy_in(&page, 0, page.size, phys, mem);
        pt.map(
            mem,
            &mut || frames.alloc(),
            page.virt,
            phys,
            page.size,
            flags,
        )
        .inspect_err(|_| frames.free(phys, page.size))
    }

    /// Lets go of page `index`, which is not to be restored: its frame is
    /// free again if nobody else holds it, and
    /// [`restore_page`](Self::restore_page) refuses it.
    pub fn give_up(&mut self, index: usize) {
        let page = self.page(index);
        let size = page.size;
        if let Data::Frame(phys) = page.data
            && self.gives
        {
            self.bytes[self.records + index * RECORD + REFERS] = GIVEN;
            self.frames -= 1;
            (self.release)(phys, size, self.meter.as_deref());
        }
    }

    /// Whether any record may be restored with others as one 2 MiB page
    /// ([`joined`](Self::joined)): a snapshot saved with tracking that
    /// gives its frames back.
    fn may_join(&self) -> bool {
        self.tracked && self.gives
    }

    /// The records restored with page `index`: those of the run it lies
    /// in if a tracked save marked that run to join (design D1 of
    /// `smaller-diffs`) and this snapshot gives its frames back, to be
    /// tried with [`restore_run`](Self::restore_run). A hint only: that
    /// call checks the run.
    pub fn joined(&self, index: usize) -> Option<core::ops::Range<usize>> {
        if !self.may_join() {
            return None;
        }
        let virt = self.page(index).virt;
        let first = index.checked_sub(((virt % LARGE) / FRAME_SIZE) as usize)?;
        let at = self.records + first * RECORD;
        let run = first..first + ENTRIES;
        (self.bytes[at + CLEAN_AT] & JOINED != 0 && run.end <= self.page_count()).then_some(run)
    }

    /// Every run [`joined`](Self::joined) gives, in order: none unless the
    /// snapshot was saved with tracking and gives its frames back.
    pub fn joined_runs(&self) -> impl Iterator<Item = core::ops::Range<usize>> + '_ {
        let pages = if self.may_join() {
            self.page_count()
        } else {
            0
        };
        (0..pages)
            .filter(|&i| self.bytes[self.records + i * RECORD + CLEAN_AT] & JOINED != 0)
            .filter_map(|i| self.joined(i).filter(|run| run.start == i))
    }

    /// Maps the records `run` as one 2 MiB page, writable and unmarked, on
    /// the frames they refer to, which `frames` adopt as one page (design
    /// D1 of `smaller-diffs`), if they still are one, whatever a save
    /// marked: 512 records of 4 KiB pages from a 2 MiB boundary, the
    /// snapshot's own references (none given back yet) to the frames of
    /// one 2 MiB page in order, all with the same flags, writable and
    /// neither executable nor write-or-execute, none in a wipe range, and
    /// no frame of it shared (a fork or a volume may have taken one since
    /// the save), all of them [kept](Frames::keep) or none. Only after [`give_back`](Self::give_back). Returns
    /// whether it did. Otherwise no page is mapped, the frames are counted
    /// as before and every record is still to restore, even when the
    /// frames are refused as one page or a table is short (change
    /// `no-memory-is-not-a-hole`): each is then restored by
    /// [`restore_page`](Self::restore_page).
    pub fn restore_run<F: EntryFormat>(
        &mut self,
        run: core::ops::Range<usize>,
        pt: &PageTable<F>,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> bool {
        if !self.gives || run.len() != ENTRIES || run.end > self.page_count() {
            return false;
        }
        let at = self.records + run.start * RECORD;
        let first = self.page(run.start);
        let Some((base, phys)) = joins(&first, self.bytes[at + REFERS]) else {
            return false;
        };
        let one_page = (base | phys) % LARGE == 0
            && (1..ENTRIES).all(|k| {
                let i = run.start + k;
                let kind = self.bytes[self.records + i * RECORD + REFERS];
                joins(&self.page(i), kind)
                    .is_some_and(|(virt, phys)| self.continues(run.start, k, i, virt, phys))
            });
        let wiped = || {
            tree::wiped(&self.bytes[self.tree_at() + 8..])
                .iter()
                .any(|&(s, e)| s < base + LARGE && base < e)
        };
        if !one_page || wiped() || frames.is_shared_run(phys, ENTRIES as u64) {
            return false;
        }
        if !frames.adopt(phys, PageSize::Large) {
            return false;
        }
        let flags = first.flags;
        if pt
            .map(
                mem,
                &mut || frames.alloc(),
                base,
                phys,
                PageSize::Large,
                flags,
            )
            .is_err()
        {
            frames.unadopt(phys, PageSize::Large);
            return false;
        }
        if let Some(meter) = &self.meter {
            // Its table's frame is the cell's now, set aside in the pot.
            meter.hand_over(ENTRIES as u64, 1);
        }
        for i in run {
            self.bytes[self.records + i * RECORD + REFERS] = GIVEN;
        }
        self.frames -= ENTRIES as u32;
        true
    }

    /// The identifier of the cell this snapshot was taken from in this
    /// kernel, 0 if it was read from bytes: a snapshot from bytes refers to
    /// no cell of this kernel (spec `snapshots`, loaded snapshots hold no
    /// authority).
    pub fn origin(&self) -> u32 {
        self.origin
    }

    /// A cell `id` with root `root` (an empty user half, sharing the kernel
    /// half as the architecture needs) in the snapshot's state, its threads'
    /// deadlines counted from monotonic time `now`, its number in its domain
    /// as captured. Its copy generation is
    /// the captured cell's ([`UNKNOWN_GENERATION`] for a version-10 file):
    /// the kernel counts the resume as a copy.
    pub fn cell(&self, id: u32, root: u64, now: u64) -> Cell {
        let s = self.state();
        let (pid, generation, exposed) = tree::copy_state(&self.bytes[self.tree_at() + 8..]);
        Cell {
            id,
            // Its number as it was (unknown in a version-10 file); the
            // kernel gives a resumed or loaded cell a new one.
            pid: if pid == 0 { id } else { pid },
            domain: 0,
            root,
            threads: self.threads(now),
            brk_start: s.brk_start,
            brk: s.brk,
            mmap_next: s.mmap_next,
            exit_status: None,
            quota: s.quota,
            cpu_ns: s.cpu_ns,
            generation,
            exposed,
            // The kernel, which holds what profiles show, sets the profile
            // the snapshot records once it checks this host can keep it
            // ([`cpu`](Self::cpu)).
            cpu: rhizo_cell::cpu::Profile::HOST,
            tracked: self.tracked,
            // Its caller's to add ([`signal_state`](Self::signal_state)).
            signals: None,
            // A snapshot is taken of a cell that ran.
            ran: true,
        }
    }
}

/// What [`Snapshot::signal_state`] restores.
#[derive(Debug, PartialEq, Eq)]
pub struct SignalState {
    pub signals: Box<Signals>,
    /// Its timer's deadline (`u64::MAX`: not armed).
    pub alarm: u64,
}

/// A cell's tree limits from its quotas (no limit on descendants).
fn limits_of(q: &Quota) -> rhizo_cap::Limits {
    rhizo_cap::Limits {
        memory: q.memory,
        cpu_ns: q.cpu_ns,
        sockets: q.sockets,
        cells: u32::MAX,
    }
}

/// Converts `bytes`, a snapshot file of any version this code converts,
/// into the current version and checks the result as a kernel of the
/// architecture it names would (`rhizo snapshot upgrade`, design D20 of
/// `add-cell-hierarchy`); returns the bytes to write.
pub fn upgrade_file(bytes: Vec<u8>, crc: Crc32c) -> Result<Vec<u8>, FormatError> {
    let bytes = upgrade(bytes, crc)?;
    let machine = match u16::from_le_bytes([bytes[12], bytes[13]]) {
        183 => Machine::Aarch64,
        62 => Machine::X86_64,
        found => {
            return Err(FormatError::Machine {
                expected: Machine::X86_64 as u16,
                found,
            });
        }
    };
    Snapshot::from_bytes(bytes.clone(), machine, crc)?;
    Ok(bytes)
}

/// Converts the exported form of a snapshot of any older format version
/// this code knows (from [`OLDEST`]) into the current one, a version at a
/// time, checksum included (design D20 of `add-cell-hierarchy`); a current
/// one comes back as it is. The bytes are checked as far as the conversion
/// needs (magic, version, checksum, the counts and lengths that place the
/// sections); [`Snapshot::from_bytes`] checks the rest. Each step gives the
/// fields it adds their safest values ([`from_10`], [`from_11`],
/// [`from_12`], [`from_13`], [`from_14`], [`from_15`], [`from_16`],
/// [`from_17`], [`from_18`], [`from_19`], [`from_20`],
/// [`from_21`], [`from_22`]).
/// Deterministic: the same file always converts to the same bytes.
pub fn upgrade(mut bytes: Vec<u8>, crc: Crc32c) -> Result<Vec<u8>, FormatError> {
    if bytes.len() < HEADER + STATE + CHECKSUM {
        return Err(FormatError::Truncated);
    }
    if &bytes[..8] != MAGIC {
        return Err(FormatError::BadMagic);
    }
    let mut version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if version == VERSION {
        return Ok(bytes);
    }
    if !(OLDEST..VERSION).contains(&version) {
        return Err(FormatError::Version(version));
    }
    let end = bytes.len() - CHECKSUM;
    let mut sum = [0; CHECKSUM];
    sum.copy_from_slice(&bytes[end..]);
    if crc(&bytes[..end]) != u32::from_le_bytes(sum) {
        return Err(FormatError::Checksum);
    }
    bytes.truncate(end);
    while version < VERSION {
        match version {
            10 => from_10(&mut bytes),
            11 => from_11(&mut bytes)?,
            12 => from_12(&bytes),
            13 => from_13(&bytes),
            14 => from_14(&bytes),
            15 => from_15(&bytes),
            16 => from_16(&bytes),
            17 => from_17(&mut bytes)?,
            18 => from_18(&mut bytes)?,
            19 => from_19(&bytes),
            20 => from_20(&mut bytes)?,
            21 => from_21(&mut bytes)?,
            _ => from_22(&bytes)?,
        }
        version += 1;
        bytes[8..12].copy_from_slice(&version.to_le_bytes());
    }
    let sum = crc(&bytes);
    bytes.extend_from_slice(&sum.to_le_bytes());
    Ok(bytes)
}

/// Version 10 to 11 (`bytes` without their checksum): appends the safest
/// tree section, the limits of its quotas, egress and ceiling `none`, no
/// CPU set, an unknown number and generation, the sticky bit set.
fn from_10(bytes: &mut Vec<u8>) {
    let at = bytes.len();
    let w = |i: usize| u64_at(bytes, HEADER + i * 8);
    let quota = Quota {
        memory: w(4),
        cpu_ns: w(5),
        files: w(7) as u32,
        sockets: (w(7) >> 32) as u32,
    };
    tree::encode(
        &TreeState {
            spec: rhizo_cap::Spec {
                limits: limits_of(&quota),
                ..rhizo_cap::Spec::default()
            },
            pid: 0,
            generation: UNKNOWN_GENERATION,
            exposed: true,
            wiped: Vec::new(),
            cpu: rhizo_cell::cpu::Seen::default(),
        },
        bytes,
    );
    // A version-11 section ends before the `ids` and `cpu` parts
    // ([`from_18`] and [`from_17`] add them).
    let len = u64_at(bytes, at) - (tree::IDS + tree::CPU) as u64;
    bytes[at..at + 8].copy_from_slice(&len.to_le_bytes());
    bytes.truncate(bytes.len() - tree::IDS - tree::CPU);
}

/// Version 11 to 12 (`bytes` without their checksum): an empty handles
/// section before the tree section, which stays last. Every count and
/// length that places it is checked: `Truncated` if they point past the
/// bytes, `BadPage` for a record of no size.
fn from_11(bytes: &mut Vec<u8>) -> Result<(), FormatError> {
    // Files, then sockets.
    let at = section_after(bytes, 2)?;
    let mut empty = Vec::with_capacity(handles::EMPTY);
    handles::encode(&Handles::default(), &mut empty);
    bytes.splice(at..at, empty);
    Ok(())
}

/// Whether a file starting with `head` is of the previous version; refused
/// if of none this kernel reads.
fn previous(head: &[u8]) -> Result<bool, FormatError> {
    if &head[..8] != MAGIC {
        return Err(FormatError::BadMagic);
    }
    match u32::from_le_bytes([head[8], head[9], head[10], head[11]]) {
        VERSION => Ok(false),
        PREVIOUS => Ok(true),
        // Older versions only through `rhizo snapshot upgrade`.
        version => Err(FormatError::Version(version)),
    }
}

/// Refuses a file of this version starting with `head` that is not for
/// `machine`.
fn on_machine(head: &[u8], machine: Machine) -> Result<(), FormatError> {
    match u16::from_le_bytes([head[12], head[13]]) {
        found if found == machine as u16 => Ok(()),
        found => Err(FormatError::Machine {
            expected: machine as u16,
            found,
        }),
    }
}

/// Where the page records of a file starting with `head` start.
fn records_at(head: &[u8]) -> usize {
    let threads = u32::from_le_bytes([head[20], head[21], head[22], head[23]]) as usize;
    let ranges = u16::from_le_bytes([head[14], head[15]]) as usize;
    // Counts are 32-bit: these products cannot overflow a 64-bit usize.
    HEADER + STATE + threads * THREAD + ranges * RANGE
}

/// How many page records a file starting with `head` has.
fn pages_of(head: &[u8]) -> usize {
    u32::from_le_bytes([head[16], head[17], head[18], head[19]]) as usize
}

/// Where the section after the first `skip` sections (files, sockets,
/// handles, and from version 22 signals: each a length and its bytes)
/// starts in `bytes`, a snapshot without its checksum. Every count and length
/// that places it is checked: `Truncated` if they point past the bytes, `BadPage` for a
/// record of no size. A base page record (version 16) holds no data.
fn section_after(bytes: &[u8], skip: usize) -> Result<usize, FormatError> {
    let short = FormatError::Truncated;
    let (pages, records) = (pages_of(bytes), records_at(bytes));
    let data_start = records + pages * RECORD;
    if bytes.len() < data_start {
        return Err(short);
    }
    let mut at = data_start as u64;
    for index in 0..pages {
        let rec = records + index * RECORD;
        let size = match bytes[rec + 16] {
            0 => PageSize::Small.bytes(),
            1 => PageSize::Large.bytes(),
            _ => return Err(FormatError::BadPage { index }),
        };
        if bytes[rec + REFERS] != BASE {
            at += size;
        }
    }
    for _ in 0..skip {
        let len = bytes.len() as u64;
        if len < at.saturating_add(8) {
            return Err(short);
        }
        at = u64_at(bytes, at as usize)
            .checked_add(at + 8)
            .filter(|&end| end <= len)
            .ok_or(short)?;
    }
    Ok(at as usize)
}

/// Version 12 to 13 (`bytes` without their checksum): nothing to add. A
/// version-12 snapshot holds no view: its files hold no snapshot view root
/// or live mount point, its descriptions none opened through a view and
/// its handles section no view record, so its sections read the same in
/// version 13, which only adds those.
fn from_12(_bytes: &[u8]) {}

/// Version 13 to 14 (`bytes` without their checksum): nothing to add. A
/// version-13 tree section has zeros in the bytes where version 14 writes
/// the module policy's kind, approver and entry count, and nothing after
/// its wipe ranges: it reads as the empty module policy, the safest (no
/// module may be added).
fn from_13(_bytes: &[u8]) {}

/// Version 14 to 15 (`bytes` without their checksum): nothing to add. A
/// version-14 handles section ends after its messages, which is how
/// version 15 writes a section with no model session: it reads as having
/// none, the safest (nothing for the host to bind).
fn from_14(_bytes: &[u8]) {}

/// Version 15 to 16 (`bytes` without their checksum): nothing to add. A
/// version-15 file has zeros in the records' kind byte and in the byte of
/// the tree section's fixed part where version 16 marks a base digest:
/// it reads as a file with no base page record and no base, the safest
/// (it needs no other module).
fn from_15(_bytes: &[u8]) {}

/// Version 16 to 17 (`bytes` without their checksum): nothing to add. A
/// version-16 handles section ends after its model sessions: it reads as
/// one whose sessions have no turn or answer waiting, the safest (nothing
/// for a broker to take again).
fn from_16(_bytes: &[u8]) {}

/// Version 17 to 18 (`bytes` without their checksum): the `cpu` part at
/// the end of the tree section, which is last, `host` with its features
/// unrecorded (design D4 of `add-cpu-profile`). What a version-17 cell saw
/// is in no file: it loads on any host as before, and its next capture
/// records the features of the host it then runs on.
fn from_17(bytes: &mut Vec<u8>) -> Result<(), FormatError> {
    // Files, sockets, then handles.
    let at = section_after(bytes, 3)?;
    if bytes.len() < at + 8 || u64_at(bytes, at) != (bytes.len() - at - 8) as u64 {
        return Err(FormatError::Truncated);
    }
    let len = u64_at(bytes, at) + tree::CPU as u64;
    bytes[at..at + 8].copy_from_slice(&len.to_le_bytes());
    // Exactly: growing by doubling would hold a large file three times.
    bytes.reserve_exact(tree::CPU);
    bytes.resize(bytes.len() + tree::CPU, 0);
    Ok(())
}

/// Version 18 to 19 (`bytes` without their checksum): the `ids` part
/// before the `cpu` part of the tree section, which is last, both zero
/// (design D4 of `diff-save`): no tracked save, a whole file. A
/// version-18 cell was never saved with tracking, and its next save is
/// whole.
fn from_18(bytes: &mut Vec<u8>) -> Result<(), FormatError> {
    // Files, sockets, then handles.
    let at = section_after(bytes, 3)?;
    if bytes.len() < at + 8 + tree::CPU || u64_at(bytes, at) != (bytes.len() - at - 8) as u64 {
        return Err(FormatError::Truncated);
    }
    let len = u64_at(bytes, at) + tree::IDS as u64;
    bytes[at..at + 8].copy_from_slice(&len.to_le_bytes());
    let cpu = bytes.len() - tree::CPU;
    // Exactly, the checksum `upgrade` appends included: growing by
    // doubling would hold a large file three times.
    bytes.reserve_exact(tree::IDS + CHECKSUM);
    bytes.splice(cpu..cpu, [0; tree::IDS]);
    Ok(())
}

/// Version 19 to 20 (`bytes` without their checksum): nothing to add. No
/// version-19 cell had a volume on disk or a call that moved a part of its
/// bytes when it was saved, and what records them was refused in it.
fn from_19(_bytes: &[u8]) {}

/// Version 20 to 21 (`bytes` without their checksum): nothing to add. A
/// version-20 socket record has no flag for a peer: it reads as a datagram
/// socket that is not connected, and a refused connection as a reset one,
/// as version 20 resumed them (change `keep-datagram-peer`). A datagram
/// socket it marks reset, which made the file unreadable, becomes an open one.
fn from_20(bytes: &mut [u8]) -> Result<(), FormatError> {
    let sockets = section_after(bytes, 1)? + 8..section_after(bytes, 2)?;
    rhizo_net::open_reset_datagrams(&mut bytes[sockets]);
    Ok(())
}

/// Version 21 to 22 (`bytes` without their checksum): an empty signals
/// section before the tree section, which stays last. What a version-21
/// cell caught, blocked or awaited is in no file: it resumes with default
/// actions, as version 21 resumed it.
fn from_21(bytes: &mut Vec<u8>) -> Result<(), FormatError> {
    // Files, sockets, then handles.
    let at = section_after(bytes, 3)?;
    // Exactly, the checksum `upgrade` appends included, as in `from_18`.
    bytes.reserve_exact(8 + CHECKSUM);
    bytes.splice(at..at, [0; 8]);
    Ok(())
}

/// Version 22 to 23 (`bytes` without their checksum): nothing to add. No
/// version-22 cell had a link when it was saved, so none in a directory it
/// shares is another's: bytes that say otherwise are refused, as version 22
/// did.
fn from_22(bytes: &[u8]) -> Result<(), FormatError> {
    let files = section_after(bytes, 0)? + 8..section_after(bytes, 1)?;
    match Fs::since_links(&bytes[files]) {
        true => Err(FormatError::BadFiles),
        false => Ok(()),
    }
}

/// A function computing the CRC-32C of exported snapshots: [`crc32c`], or
/// one with the same results that uses the CPU's CRC instructions, which
/// the kernel passes in (change `fast-mem-primitives`).
pub type Crc32c = fn(&[u8]) -> u32;

/// CRC-32C (Castagnoli, reflected, as iSCSI and ext4 use it) of `bytes`,
/// eight bytes at a time ("slicing by 8"): the portable form, and the
/// reference the kernel's accelerated one is tested against.
pub fn crc32c(bytes: &[u8]) -> u32 {
    crc32c_on(0, bytes)
}

/// The CRC-32C of `bytes` after others whose own is `sum`.
pub fn crc32c_on(sum: u32, bytes: &[u8]) -> u32 {
    const TABLES: [[u32; 256]; 8] = {
        let mut t = [[0u32; 256]; 8];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut bit = 0;
            while bit < 8 {
                c = if c & 1 != 0 {
                    c >> 1 ^ 0x82f6_3b78
                } else {
                    c >> 1
                };
                bit += 1;
            }
            t[0][i] = c;
            i += 1;
        }
        let mut k = 1;
        while k < 8 {
            let mut i = 0;
            while i < 256 {
                let c = t[k - 1][i];
                t[k][i] = c >> 8 ^ t[0][(c & 0xff) as usize];
                i += 1;
            }
            k += 1;
        }
        t
    };
    let byte = |c: u32, b: u8| TABLES[0][((c ^ b as u32) & 0xff) as usize] ^ c >> 8;
    let mut words = bytes.chunks_exact(8);
    let mut c = !sum;
    for w in &mut words {
        let mut word = [0; 8];
        word.copy_from_slice(w);
        let v = u64::from_le_bytes(word) ^ c as u64;
        c = (0..8).fold(0, |acc, k| {
            acc ^ TABLES[7 - k][(v >> (8 * k) & 0xff) as usize]
        });
    }
    !words.remainder().iter().fold(c, |c, &b| byte(c, b))
}

#[cfg(test)]
mod accel_tests;
#[cfg(test)]
mod base_tests;
#[cfg(test)]
mod cpu_tests;
#[cfg(test)]
mod diff_tests;
#[cfg(test)]
mod family_tests;
#[cfg(test)]
mod handle_tests;
#[cfg(test)]
mod join_tests;
#[cfg(test)]
mod module_tests;
#[cfg(test)]
mod outgoing_tests;
#[cfg(test)]
mod piece_tests;
#[cfg(test)]
mod signal_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod view_tests;
#[cfg(test)]
mod volume_tests;
#[cfg(test)]
mod walk_tests;
