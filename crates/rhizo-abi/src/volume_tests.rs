//! Calls on the files of a volume (change `add-volumes`, design D6), against
//! a disk in memory that answers one request at a time.

use super::*;
use crate::tests::{DATA, World};
use rhizo_cell::signals::SIGUSR1;
use rhizo_fs::store::attach::Attach;
use rhizo_fs::store::format::{CACHE_MIN, Entry, Shape, Table};
use rhizo_fs::store::{Op, Request};
use rhizo_fs::{BLOCK as FILE_BLOCK, Fs, Lock, Tables, Volume};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Mutex;

// AArch64 call numbers and flags.
const FCNTL: u64 = 25;
const FLOCK: u64 = 32;
const MKDIRAT: u64 = 34;
const FTRUNCATE: u64 = 46;
const OPENAT: u64 = 56;
const PIPE2: u64 = 59;
const LSEEK: u64 = 62;
const READ: u64 = 63;
const WRITE: u64 = 64;
const READV: u64 = 65;
const WRITEV: u64 = 66;
const PREAD: u64 = 67;
const PWRITE: u64 = 68;
const FSYNC: u64 = 82;
const FDATASYNC: u64 = 83;
const TGKILL: u64 = 131;
const RT_SIGACTION: u64 = 134;
const RT_SIGRETURN: u64 = 139;
const SOCKET: u64 = 198;
const CLONE: u64 = 220;
const AT_FDCWD: u64 = -100i64 as u64;
const O_RDWR: u64 = 2;
const O_CREAT: u64 = 0x40;
const O_APPEND: u64 = 0x400;
const O_DSYNC: u64 = 0x1000;
const DUP3: u64 = 24;
const O_SYNC: u64 = 0x10_1000;

/// Where the cell keeps what it writes, and where it reads to.
const FROM: u64 = 0x100_0000;
const TO: u64 = 0x200_0000;
/// More changes than the volume's cache takes before a commit.
const BIG: usize = (CACHE_MIN as usize / 2 + 20) * FILE_BLOCK + 100;

/// A checksum good enough for a disk that tells the truth.
fn sum(bytes: &[u8]) -> u32 {
    let mut s = 1u64;
    for c in bytes.chunks(8) {
        let mut word = [0; 8];
        word[..c.len()].copy_from_slice(c);
        s = (s.rotate_left(5) ^ u64::from_le_bytes(word)).wrapping_mul(0x5851_f42d_4c95_7f2d);
    }
    (s >> 32) as u32
}

/// The first `len` bytes the cell writes.
fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i / 7 + i / FILE_BLOCK) as u8).collect()
}

struct Alone(Mutex<Tables>);

std::thread_local! {
    /// A reader on another CPU, who looks each time the volume is let go.
    static READER: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
}

impl Lock for Alone {
    fn with(&self, f: &mut dyn FnMut(&mut Tables)) {
        let mut tables = self.0.lock().unwrap();
        crate::tests::VOLUME_HELD.set(true);
        f(&mut tables);
        crate::tests::VOLUME_HELD.set(false);
        drop(tables);
        // Taken, so that it does not see its own looks.
        if let Some(mut reader) = READER.take() {
            reader();
            READER.set(Some(reader));
        }
    }
}

type Blocks = BTreeMap<u64, [u8; FILE_BLOCK]>;

/// What `blocks` hold from block `at` on, for a read of a volume.
fn at(blocks: &Blocks, at: u64) -> impl Fn(usize, &mut [u8; FILE_BLOCK]) {
    move |i, b| *b = blocks.get(&(at + i as u64)).copied().unwrap_or([0; _])
}

/// A cell with a volume at `/v`, and its disk.
struct Rig {
    w: World,
    volume: Volume,
    entry: Entry,
    /// What the disk shows, and what a power loss would leave.
    shown: Blocks,
    kept: Blocks,
    /// Every request fails from now on.
    broken: bool,
    now: u64,
    /// Times the last call waited.
    waits: usize,
}

fn attach(entry: &Entry, blocks: &Blocks) -> Volume {
    let mut a = Attach::new(entry.clone(), None, sum);
    while let Some((from, _)) = a.next() {
        a.done(at(blocks, from)).expect("a sound volume");
    }
    a.finish(|t| Box::new(Alone(Mutex::new(t)))).expect("read")
}

impl Rig {
    fn new() -> Self {
        let shape = Shape {
            blocks: 1024,
            files: 16,
            cache: CACHE_MIN,
        };
        let first = Table::first([7; 16]);
        let (table, ops) = first
            .create(b"data", [1; 16], (shape, shape), 1 << 16, sum)
            .unwrap();
        let mut shown = Blocks::new();
        for op in first.write(sum).into_iter().chain(ops) {
            if let Op::Write { at, data } = op {
                shown.extend((at..).zip(data.iter().map(|b| **b)));
            }
        }
        let entry = table.volumes[0].clone();
        let volume = attach(&entry, &shown);
        let mut w = World::new(Arch::Aarch64);
        w.fs.mount_live(b"/v", &volume, true).unwrap();
        let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
        for (addr, len) in [(FROM, BIG), (TO, BIG), (STACK_TOP - 0x1_0000, 0x1_0000)] {
            w.map(addr, align_up(len as u64, FRAME_SIZE), rw);
        }
        w.poke(FROM, &data(12_000));
        Self {
            w,
            volume,
            entry,
            kept: shown.clone(),
            shown,
            broken: false,
            now: 0,
            waits: 0,
        }
    }

    /// One whose cell has [`BIG`] bytes to write.
    fn big() -> Self {
        let mut r = Self::new();
        r.w.poke(FROM, &data(BIG));
        r
    }

    /// Commits, attaches the volume again, its cache empty, and opens
    /// `path` in it.
    fn again(&mut self, fd: u64, path: &str) -> u64 {
        assert_eq!(self.call(FSYNC, &[fd]), 0);
        self.volume = attach(&self.entry, &self.kept);
        self.w.fs.unmount(b"/v").unwrap();
        self.w.fs.mount_live(b"/v", &self.volume, true).unwrap();
        self.open(path, 0)
    }

    /// Answers the volume's next request; whether it has one or works on.
    fn answer(&mut self) -> bool {
        let Some(Request { tag, op }) = self.volume.next(self.now) else {
            return self.volume.is_committing();
        };
        let mut from = 0;
        match op {
            _ if self.broken => {}
            Op::Read { at, .. } => from = at,
            Op::Write { at, data } => {
                self.shown.extend((at..).zip(data.iter().map(|b| **b)));
            }
            Op::Flush => self.kept.clone_from(&self.shown),
        }
        let read = at(&self.shown, from);
        self.volume.done(tag, !self.broken, read).unwrap();
        true
    }

    /// Answers until a thread that waits can run.
    fn wake(&mut self) {
        loop {
            assert!(self.answer(), "a wait for nothing");
            if self.w.disk_answered() {
                break;
            }
        }
    }

    /// Makes a call to its end, as the kernel does.
    fn call(&mut self, nr: u64, args: &[u64]) -> i64 {
        self.waits = 0;
        loop {
            let pc = self.w.cell.regs().pc;
            let (result, outcome) = self.w.call(nr, args);
            if outcome != Outcome::Block {
                return result;
            }
            self.waits += 1;
            let tid = self.w.cell.threads.current().tid;
            assert!(!self.w.cell.threads.is_runnable(), "it uses no CPU");
            self.wake();
            let t = self.w.cell.threads.get(tid).unwrap();
            assert!(t.wait.is_ready());
            if t.regs.pc == pc {
                return t.regs.gpr[0] as i64;
            }
            assert_eq!(t.regs.pc, pc - 4, "at its call again");
            self.w.cell.regs_mut().pc = pc;
        }
    }

    fn open(&mut self, path: &str, flags: u64) -> u64 {
        self.w.poke(DATA, format!("{path}\0").as_bytes());
        let fd = self.call(OPENAT, &[AT_FDCWD, DATA, O_RDWR | flags]);
        u64::try_from(fd).expect("it opens")
    }

    /// As [`open`](Self::open), for a call that does not wait, with another
    /// thread that can run.
    fn open_beside(&mut self, path: &str, flags: u64) -> u64 {
        self.w.poke(DATA, format!("{path}\0").as_bytes());
        let opened = self.w.call(OPENAT, &[AT_FDCWD, DATA, O_RDWR | flags]);
        u64::try_from(opened.0).expect("it opens")
    }

    fn open_dir(&mut self, path: &str) -> u64 {
        self.w.poke(DATA, format!("{path}\0").as_bytes());
        let fd = self.call(OPENAT, &[AT_FDCWD, DATA, 0]);
        u64::try_from(fd).expect("it opens")
    }

    /// Stores the vector `pieces` (address and length) and returns where.
    fn vector(&mut self, pieces: &[(u64, usize)]) -> u64 {
        let words = pieces.iter().flat_map(|&(a, n)| [a, n as u64]);
        let bytes: Vec<u8> = words.flat_map(u64::to_le_bytes).collect();
        self.w.poke(DATA, &bytes);
        DATA
    }

    /// The bytes of file `name` a power loss now would leave.
    fn after_power_loss(&self, name: &str) -> Vec<u8> {
        let volume = attach(&self.entry, &self.kept);
        let mut fs = Fs::new();
        fs.mount_live(b"/v", &volume, false).unwrap();
        let how = rhizo_fs::OpenFlags {
            read: true,
            ..Default::default()
        };
        let Ok(fd) = fs.open(None, name.as_bytes(), how, 0) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        loop {
            match fs.read_with(fd, out.len() as u64, FILE_BLOCK, |b| {
                out.extend_from_slice(b);
                true
            }) {
                Ok(Some(0)) => return out,
                Ok(_) => {}
                Err(rhizo_fs::Error::Wait) => {
                    let Request { tag, op } = volume.next(0).expect("a read");
                    let Op::Read { at: from, .. } = op else {
                        panic!("only read")
                    };
                    volume.done(tag, true, at(&self.kept, from)).unwrap();
                }
                Err(e) => panic!("{e:?}"),
            }
        }
    }

    /// A handler for `SIGUSR1` and a second thread; returns the first
    /// thread and the second.
    fn two_threads(&mut self) -> (u32, u32) {
        self.w.services.return_page = Some(self.w.frame());
        let action = [0x40_2000u64, 0, 0, 0];
        let bytes: Vec<u8> = action.into_iter().flat_map(u64::to_le_bytes).collect();
        self.w.poke(DATA, &bytes);
        assert_eq!(
            self.w.call(RT_SIGACTION, &[SIGUSR1.into(), DATA, 0, 8]).0,
            0
        );
        let me = self.w.cell.threads.current().tid;
        let other = self.w.call(CLONE, &[0x0005_0f00, 0, 0, 0, 0]).0 as u32;
        (me, other)
    }

    /// Thread `from` sends `SIGUSR1` to thread `to`, which is current after.
    fn signal(&mut self, from: u32, to: u32) {
        assert!(self.w.cell.threads.make_current(from));
        let pid = self.w.cell.pid.into();
        let sent = self.w.call(TGKILL, &[pid, to.into(), SIGUSR1.into()]);
        assert_eq!(sent.0, 0);
        assert!(self.w.cell.threads.make_current(to));
    }

    /// The current thread runs its handler, which makes a call of its own
    /// and returns: the result and program counter the thread goes on with.
    fn handler(&mut self) -> (i64, u64) {
        assert_eq!(self.w.deliver(), Delivered::Handler);
        assert_eq!(self.w.cell.regs().pc, 0x40_2000);
        assert_eq!(self.w.call(WRITE, &[1, FROM, 5]).0, 5, "a count of its own");
        self.w.call(RT_SIGRETURN, &[]);
        (self.w.cell.regs().gpr[0] as i64, self.w.cell.regs().pc)
    }
}

#[test]
fn volume_reads_and_writes_give_whole_counts() {
    let mut r = Rig::big();
    let fd = r.open("/v/a", O_CREAT);
    let big = BIG as i64;
    assert_eq!(r.call(WRITE, &[fd, FROM, BIG as u64]), big);
    assert!(r.waits > 0, "more than the cache takes at once");
    assert_eq!(r.call(LSEEK, &[fd, 0, 1]), big, "the offset moved once");
    // From the start in one read, by offset, and past the end.
    let fd = r.again(fd, "/v/a");
    assert_eq!(r.call(READ, &[fd, TO, BIG as u64]), big);
    assert!(r.waits > 1);
    assert!(r.w.peek(TO, BIG) == data(BIG));
    assert_eq!(r.call(READ, &[fd, TO, 10]), 0, "at the end");
    assert_eq!(r.call(PREAD, &[fd, TO, BIG as u64, 10]), big - 10);
    assert!(r.w.peek(TO, BIG - 10) == data(BIG)[10..]);
    assert_eq!(r.call(LSEEK, &[fd, 0, 1]), big, "left where it was");
    assert_eq!(r.call(PWRITE, &[fd, FROM + 1, BIG as u64 - 1, 0]), big - 1);
    assert_eq!(r.call(PREAD, &[fd, TO, BIG as u64 - 1, 0]), big - 1);
    assert!(r.w.peek(TO, BIG - 1) == data(BIG)[1..]);
}

#[test]
fn volume_vectors_go_on_inside_an_entry() {
    let mut r = Rig::big();
    let fd = r.open("/v/a", O_CREAT);
    let big = BIG as i64;
    let cuts = |at: u64| {
        let (a, b) = (5000, BIG - 9000);
        [
            (at, a),
            (at, 0),
            (at + a as u64, b - a),
            (at + b as u64, BIG - b),
        ]
    };
    let v = r.vector(&cuts(FROM));
    assert_eq!(r.call(WRITEV, &[fd, v, 4]), big);
    assert!(r.waits > 0);
    let fd = r.again(fd, "/v/a");
    let v = r.vector(&cuts(TO));
    assert_eq!(r.call(READV, &[fd, v, 4]), big);
    assert!(r.waits > 1);
    assert!(r.w.peek(TO, BIG) == data(BIG));
}

#[test]
fn volume_append_is_not_repeated() {
    let mut r = Rig::big();
    let fd = r.open("/v/log", O_CREAT | O_APPEND);
    assert_eq!(r.call(WRITE, &[fd, FROM, 6000]), 6000);
    assert_eq!(r.call(WRITE, &[fd, FROM, BIG as u64]), BIG as i64);
    assert!(r.waits > 0);
    assert_eq!(r.call(LSEEK, &[fd, 0, 2]), 6000 + BIG as i64);
    assert_eq!(r.call(PREAD, &[fd, TO, BIG as u64, 6000]), BIG as i64);
    assert!(r.w.peek(TO, BIG) == data(BIG));
}

/// Blocks and holes of a volume's files are the disk's: a write past the end
/// counts nothing in the cell's memory, however often it waits.
#[test]
fn volume_writes_take_no_memory_of_the_cell() {
    let mut r = Rig::big();
    let fd = r.open("/v/a", O_CREAT);
    let held = r.w.frames.kernel;
    r.w.frames.kernel_limit = held;
    let (big, far) = (BIG as i64, 30 * FILE_BLOCK as u64);
    assert_eq!(r.call(PWRITE, &[fd, FROM, BIG as u64, far]), big);
    assert!(r.waits > 0, "made again");
    assert_eq!(r.w.frames.kernel, held);
    assert_eq!(r.call(PREAD, &[fd, TO, BIG as u64, far]), big);
    assert!(r.w.peek(TO, BIG) == data(BIG));
}

#[test]
fn volume_changes_are_durable_once_a_sync_returns() {
    for sync in [FSYNC, FDATASYNC] {
        let mut r = Rig::new();
        let fd = r.open("/v/a", O_CREAT);
        assert_eq!(r.call(WRITE, &[fd, FROM, 9000]), 9000);
        assert_eq!(r.waits, 0, "nobody asked for a commit");
        assert!(r.after_power_loss("/v/a").is_empty());
        assert_eq!(r.call(sync, &[fd]), 0);
        assert_eq!(r.waits, 1, "one wait, for the commit");
        assert!(r.after_power_loss("/v/a") == data(9000));
        // A directory too, and what its commit leaves out waits for another.
        assert_eq!(r.call(FTRUNCATE, &[fd, 100]), 0);
        let root = r.open_dir("/v");
        assert_eq!(r.call(sync, &[root]), 0);
        assert!(r.after_power_loss("/v/a") == data(100));
        assert_eq!(r.call(sync, &[fd]), 0);
        assert_eq!(r.waits, 0, "nothing changed");
        // Files in memory have nothing to wait for.
        let own = r.open("/a", O_CREAT | O_SYNC);
        assert_eq!(r.call(WRITE, &[own, FROM, 9000]), 9000);
        assert_eq!((r.call(sync, &[own]), r.waits), (0, 0));
    }
}

#[test]
fn volume_writes_with_o_sync_are_durable_when_they_return() {
    for flag in [O_SYNC, O_DSYNC] {
        let mut r = Rig::big();
        let fd = r.open("/v/a", O_CREAT | flag);
        assert_eq!(r.call(FCNTL, &[fd, 3, 0]) as u64, O_RDWR | flag);
        assert_eq!(r.call(WRITE, &[fd, FROM, 9000]), 9000);
        assert!(r.after_power_loss("/v/a") == data(9000));
        assert_eq!(r.call(PWRITE, &[fd, FROM, BIG as u64, 0]), BIG as i64);
        assert!(r.after_power_loss("/v/a") == data(BIG));
        assert_eq!(r.call(PREAD, &[fd, TO, 10_000, 0]), 10_000);
        let v = r.vector(&[(FROM + 1, 5000), (FROM + 5001, 5000)]);
        assert_eq!(r.call(LSEEK, &[fd, 0, 0]), 0);
        assert_eq!(r.call(WRITEV, &[fd, v, 2]), 10_000);
        assert_eq!(r.waits, 1, "one commit for all of it");
        assert!(r.after_power_loss("/v/a")[..10_000] == data(10_001)[1..]);
        assert_eq!(r.call(READ, &[fd, TO, 100]), 100);
    }
}

#[test]
fn volume_that_failed_answers_eio() {
    const EIO: i64 = -5;
    for flag in [0, O_SYNC] {
        let mut r = Rig::big();
        let fd = r.open("/v/a", O_CREAT | flag);
        let other = r.open("/v/b", O_CREAT);
        assert_eq!(r.call(WRITE, &[other, FROM, 100]), 100);
        r.broken = true;
        match flag {
            0 => assert_eq!(r.call(FSYNC, &[other]), EIO),
            // Bytes that are not durable are no count.
            _ => assert_eq!(r.call(WRITE, &[fd, FROM, BIG as u64]), EIO),
        }
        assert_eq!(r.w.cell.threads.current().done, 0);
        assert_eq!(r.call(PREAD, &[other, TO, 100, 0]), EIO);
        assert_eq!(r.call(WRITE, &[fd, FROM, 100]), EIO);
        assert_eq!(r.call(FSYNC, &[fd]), EIO);
        r.w.poke(DATA, b"/v/d\0");
        assert_eq!(r.call(MKDIRAT, &[AT_FDCWD, DATA, 0]), EIO);
    }
}

#[test]
fn volume_revoked_ends_the_wait_for_its_commit() {
    let mut r = Rig::new();
    let fd = r.open("/v/a", O_CREAT);
    assert_eq!(r.call(WRITE, &[fd, FROM, 100]), 100);
    assert_eq!(r.w.call(FSYNC, &[fd]).1, Outcome::Block);
    assert!(!r.w.disk_answered(), "not yet");
    r.w.fs.unmount(b"/v").unwrap();
    assert!(r.w.disk_answered());
    assert_eq!(r.w.cell.regs().gpr[0] as i64, -5);
}

#[test]
fn volume_read_only_sync_waits_and_asks_for_nothing() {
    let mut r = Rig::new();
    let fd = r.open("/v/a", O_CREAT);
    // Nothing changed since the attach but this: a commit, then none.
    assert_eq!(r.call(FSYNC, &[fd]), 0);
    r.w.fs.mount_live(b"/r", &r.volume, false).unwrap();
    r.w.poke(DATA, b"/r/a\0");
    let reader = r.call(OPENAT, &[AT_FDCWD, DATA, 0]) as u64;
    assert_eq!((r.call(FSYNC, &[reader]), r.waits), (0, 0));
    assert_eq!(r.call(WRITE, &[fd, FROM, 100]), 100);
    assert_eq!(r.w.call(FSYNC, &[reader]).1, Outcome::Block);
    assert!(!r.answer(), "no request yet");
    assert!(!r.w.disk_answered());
    r.now += 60_000;
    r.wake();
    assert_eq!(r.w.cell.regs().gpr[0], 0);
    assert!(r.after_power_loss("/v/a") == data(100));
}

#[test]
fn volume_wait_ends_with_its_count_at_a_signal() {
    let mut r = Rig::big();
    let fd = r.open("/v/a", O_CREAT);
    assert_eq!(r.call(WRITE, &[fd, FROM, BIG as u64]), BIG as i64);
    let fd = r.again(fd, "/v/a");
    let (me, other) = r.two_threads();
    let pc = r.w.cell.regs().pc;
    // Nothing moved yet: the handler runs, and the call is made again.
    let read = [fd, TO, BIG as u64, 0];
    assert_eq!(r.w.call(PREAD, &read).1, Outcome::Block);
    r.signal(other, me);
    assert_eq!(r.handler(), (fd as i64, pc - 4), "at its call again");
    r.w.cell.regs_mut().pc = pc;
    // Some moved: the count is the result, before the handler runs.
    while r.w.cell.threads.current().done == 0 {
        assert_eq!(r.w.call(PREAD, &read).1, Outcome::Block);
        r.w.cell.regs_mut().pc = pc;
        assert_eq!(r.w.cell.threads.current().wait, Wait::Volume);
        r.wake();
    }
    r.w.cell.regs_mut().pc = pc - 4;
    let moved = r.w.cell.threads.current().done;
    r.signal(other, me);
    assert_eq!(r.handler(), (moved.into(), pc));
    assert!(r.w.peek(TO, moved as usize) == data(moved as usize));
    assert_eq!(r.w.cell.threads.current().done, 0);
}

#[test]
fn volume_commit_is_not_ended_by_a_signal() {
    let mut r = Rig::new();
    let (me, other) = r.two_threads();
    let fd = r.open_beside("/v/a", O_CREAT);
    assert_eq!(r.w.call(WRITE, &[fd, FROM, 100]).0, 100);
    let pc = r.w.cell.regs().pc;
    assert_eq!(r.w.call(FSYNC, &[fd]).1, Outcome::Block);
    r.signal(other, me);
    assert!(matches!(
        r.w.cell.threads.current().wait,
        Wait::Commit { .. }
    ));
    r.wake();
    assert_eq!(r.handler(), (0, pc), "its result, then the handler");
    assert!(r.after_power_loss("/v/a") == data(100));
}

/// A call that moved bytes and waits, when a copy of the cell is made and no
/// memory is left for the tables they share: it ends with its count, durable
/// with `O_SYNC`, and the next call starts at its first byte.
#[test]
fn volume_wait_ends_with_its_count_without_memory_for_a_copy() {
    let len = BIG as u64;
    for (nr, flag) in [(WRITE, 0), (WRITE, O_SYNC), (WRITEV, O_SYNC), (READ, 0)] {
        let mut r = Rig::big();
        let mut fd = r.open("/v/a", O_CREAT | flag);
        let mut args = [fd, FROM, len];
        if nr == WRITEV {
            args = [fd, r.vector(&[(FROM, 5000), (FROM + 5000, BIG - 5000)]), 2];
        }
        if nr == READ {
            assert_eq!(r.call(WRITE, &args), BIG as i64);
            fd = r.again(fd, "/v/a");
            args = [fd, TO, len];
        }
        let pc = r.w.cell.regs().pc;
        while r.w.cell.threads.current().done == 0 {
            assert_eq!(r.w.call(nr, &args).1, Outcome::Block);
            r.w.cell.regs_mut().pc = pc;
            r.wake();
        }
        let moved = i64::from(r.w.cell.threads.current().done);
        let copy = r.w.fs.clone();
        r.w.services.room = Some(0);
        assert_eq!(r.w.call(nr, &args), (moved, Outcome::Resume), "{nr}");
        if flag == O_SYNC {
            assert!(r.after_power_loss("/v/a") == data(moved as usize));
        }
        drop(copy);
        r.w.services.room = None;
        assert_eq!(r.call(LSEEK, &[fd, 0, 1]), moved, "{nr}: what it says");
        // The next call moves all of its own bytes.
        if nr == READ {
            r.w.poke(TO, &[0xee; 100]);
            assert_eq!(r.call(READ, &[fd, TO, 100]), 100);
            assert!(r.w.peek(TO, 100) == data(BIG)[moved as usize..][..100]);
        } else {
            assert_eq!(r.call(WRITE, &[fd, FROM + 1, 100]), 100);
            assert_eq!(r.call(PREAD, &[fd, TO, 100, moved as u64]), 100);
            assert!(r.w.peek(TO, 100) == data(101)[1..]);
        }
    }
}

#[test]
fn volume_o_sync_count_at_a_signal_is_durable() {
    let mut r = Rig::big();
    let (me, other) = r.two_threads();
    let fd = r.open_beside("/v/a", O_CREAT | O_SYNC);
    let pc = r.w.cell.regs().pc;
    assert_eq!(r.w.call(WRITE, &[fd, FROM, BIG as u64]).1, Outcome::Block);
    let moved = r.w.cell.threads.current().done;
    assert!(moved > 0, "the cache is full");
    r.signal(other, me);
    assert!(
        !r.w.cell.threads.current().wait.is_ready(),
        "not before its bytes are durable"
    );
    r.wake();
    assert_eq!(r.handler(), (moved.into(), pc));
    assert!(r.after_power_loss("/v/a") == data(moved as usize));
}

/// `struct flock` of a write lock on the whole file.
fn whole_file() -> [u8; 32] {
    let mut lock = [0u8; 32];
    lock[0] = 1;
    lock
}

/// Locks are on files and directories, and not through a view that may only
/// be read.
#[test]
fn lock_requests_fail_on_all_else() {
    const ENOLCK: i64 = 37;
    let mut r = Rig::new();
    r.w.fs.mount_live(b"/r", &r.volume, false).unwrap();
    for path in ["/a", "/v/a"] {
        let fd = r.open(path, O_CREAT);
        assert_eq!(r.call(FLOCK, &[fd, 2]), 0);
    }
    let mut fds = vec![
        (1, -EINVAL),
        (r.open("/dev/null", 0), -EINVAL),
        (r.open_dir("/r"), -ENOLCK),
    ];
    assert_eq!(r.call(PIPE2, &[DATA + 8, 0]), 0);
    let ends = r.w.peek(DATA + 8, 8);
    fds.extend(ends.chunks(4).map(|b| (u64::from(b[0]), -EINVAL)));
    fds.push((r.call(SOCKET, &[2, 1, 0]) as u64, -EINVAL));
    let mut lock = whole_file();
    lock[0] = 0; // a read lock, for which all are open
    for (fd, error) in fds {
        for op in [1, 2, 4 | 2, 8] {
            assert_eq!(r.call(FLOCK, &[fd, op]), error);
        }
        // F_GETLK, F_SETLK, F_SETLKW, and the same of `F_OFD_`.
        for command in [5, 6, 7, 36, 37, 38] {
            r.w.poke(DATA, &lock);
            assert_eq!(r.call(FCNTL, &[fd, command, DATA]), error);
            assert_eq!(r.w.peek(DATA, 32), lock, "no lock reported as free");
        }
    }
}

/// Another cell's lock on a file of a volume is told of without saying whose
/// it is, keeps this one out, and counts nothing for it.
#[test]
fn a_lock_of_another_cell_is_nobody_s_in_particular() {
    const EAGAIN: i64 = 11;
    let mut r = Rig::new();
    let fd = r.open("/v/a", O_CREAT | O_RDWR);
    let mut other = Fs::new();
    other.mount_live(b"/w", &r.volume, true).unwrap();
    let flags = rhizo_fs::OpenFlags {
        write: true,
        ..Default::default()
    };
    let theirs = other.open(None, b"/w/a", flags, 1).unwrap();
    let range = rhizo_fs::Range {
        first: 5,
        last: 9,
        exclusive: true,
    };
    let holder = rhizo_fs::Holder::Process;
    other.lock(theirs, holder, range, (99, false)).unwrap();

    r.w.poke(DATA, &whole_file());
    assert_eq!(r.call(FCNTL, &[fd, 6, DATA]), -EAGAIN);
    assert_eq!(r.call(FCNTL, &[fd, 5, DATA]), 0);
    let told = r.w.peek(DATA, 32);
    let word = |at: usize| u64::from_le_bytes(told[at..at + 8].try_into().unwrap());
    assert_eq!((told[0], word(8), word(16)), (1, 5, 5));
    assert_eq!(told[24..28], [0; 4], "the process of no cell");
    other.close(theirs).unwrap();
    r.w.poke(DATA, &whole_file());
    assert_eq!(r.call(FCNTL, &[fd, 6, DATA]), 0);
}

/// Bringing a page in may take memory, and wait for the locks that takes,
/// which another CPU may hold while it waits for the volume's: the page a
/// copy misses is brought in with the volume unlocked (the pager checks),
/// and the piece that missed it is moved once.
#[test]
fn pages_are_brought_in_with_the_volume_unlocked() {
    const FROM_SNAPSHOT: u64 = 0x300_0000;
    const TO_SNAPSHOT: u64 = 0x301_0000;
    const PAGE: usize = FRAME_SIZE as usize;
    let mut r = Rig::new();
    let missing = |r: &mut Rig, at: u64, bytes: &[u8]| {
        let frame = r.w.frames.alloc().unwrap();
        r.w.mem.write_bytes(frame, bytes);
        r.w.pager.pending = Some((at, rhizo_mm::paging::PageSize::Small, frame));
    };
    let want = data(100 + PAGE);
    let fd = r.open("/v/a", O_CREAT | O_APPEND);
    assert_eq!(r.call(WRITE, &[fd, FROM, 100]), 100);
    missing(&mut r, FROM_SNAPSHOT, &want[100..]);
    let len = PAGE as u64;
    assert_eq!(r.call(WRITE, &[fd, FROM_SNAPSHOT, len]), PAGE as i64);
    assert_eq!(r.call(LSEEK, &[fd, 0, 2]), want.len() as i64);

    missing(&mut r, TO_SNAPSHOT, &[0; PAGE]);
    // Two pages asked for: the second cannot be brought in.
    assert_eq!(r.call(PREAD, &[fd, TO_SNAPSHOT, 2 * len, 0]), PAGE as i64);
    assert!(r.w.peek(TO_SNAPSHOT, PAGE) == want[..PAGE]);
    assert_eq!(r.call(PREAD, &[fd, TO_SNAPSHOT, 100, len]), 100);
    assert!(r.w.peek(TO_SNAPSHOT, 100) == want[PAGE..]);
    assert_eq!(r.call(PREAD, &[fd, TO_SNAPSHOT + len, 1, 0]), -EFAULT);
    assert_eq!(r.call(PWRITE, &[fd, TO_SNAPSHOT + len, 1, 0]), -EFAULT);
}

/// Spec `files`, "Blocks are written whole": from memory that is not
/// aligned to the file's blocks, with the second page still to be brought
/// in. Whenever another cell looks, the file ends where a block does, and a
/// block written over is all old or all new.
#[test]
fn another_cell_sees_blocks_whole() {
    const FROM_SNAPSHOT: u64 = 0x300_0000;
    const TWO: usize = 2 * FILE_BLOCK;
    let mut r = Rig::new();
    let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
    let page = FRAME_SIZE as usize;
    r.w.map(FROM_SNAPSHOT, FRAME_SIZE, rw);
    r.w.map(FROM_SNAPSHOT + 2 * FRAME_SIZE, FRAME_SIZE, rw);
    let at = page - 344;
    r.w.poke(FROM_SNAPSHOT + at as u64, &[7; 344]);
    r.w.poke(FROM_SNAPSHOT + 2 * FRAME_SIZE, &[7; FILE_BLOCK]);
    let fd = r.open("/v/f", O_CREAT);

    let mut other = Fs::new();
    other.mount_live(b"/v", &r.volume, false).unwrap();
    let how = rhizo_fs::OpenFlags {
        read: true,
        ..Default::default()
    };
    let theirs = other.open(None, b"/v/f", how, 0).unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let looks = seen.clone();
    READER.set(Some(Box::new(move || {
        let mut blocks = Vec::new();
        let end = loop {
            let at = blocks.len() * FILE_BLOCK;
            let mut same = None;
            let n = other
                .read_with(theirs, at as u64, FILE_BLOCK, |b| {
                    same = b.iter().all(|&x| x == b[0]).then_some(b[0]);
                    true
                })
                .unwrap();
            match n {
                Some(FILE_BLOCK) => blocks.push(same.expect("a block half written")),
                n => break n,
            }
        };
        assert_eq!(end, Some(0), "the file ends in block {}", blocks.len());
        looks.borrow_mut().push(blocks);
    })));
    let frame = r.w.frames.alloc().unwrap();
    r.w.mem.write_bytes(frame, &[7; FILE_BLOCK]);
    r.w.pager.pending = Some((FROM_SNAPSHOT + FRAME_SIZE, PageSize::Small, frame));
    let from = FROM_SNAPSHOT + at as u64;
    assert_eq!(r.call(PWRITE, &[fd, from, TWO as u64, 0]), TWO as i64);
    r.w.poke(from, &[8; TWO]);
    assert_eq!(r.call(PWRITE, &[fd, from, TWO as u64, 0]), TWO as i64);
    drop(READER.take());
    let mut seen = seen.take();
    seen.dedup();
    let steps: [&[u8]; 5] = [&[], &[7], &[7, 7], &[8, 7], &[8, 8]];
    assert_eq!(seen, steps);
}

/// A block written from two pages, the second of which the cell does not
/// have: what the first holds is written and counted, as on Linux, and the
/// rest of the block is as it was. The same in a file of its own.
#[test]
fn a_block_with_a_page_missing_is_written_up_to_it() {
    for path in ["/v/f", "/f"] {
        let mut r = Rig::new();
        let fd = r.open(path, O_CREAT);
        let block = FILE_BLOCK as u64;
        assert_eq!(r.call(PWRITE, &[fd, FROM, block, 0]), block as i64);
        let last = FROM + align_up(BIG as u64, FRAME_SIZE) - 344;
        r.w.poke(last, &[9; 344]);
        assert_eq!(r.call(PWRITE, &[fd, last, block, 0]), 344, "{path}");
        assert_eq!(r.call(PWRITE, &[fd, last + 344, block, 0]), -EFAULT);
        assert_eq!(r.call(PREAD, &[fd, TO, 2 * block, 0]), block as i64);
        let mut want = data(FILE_BLOCK);
        want[..344].fill(9);
        assert!(r.w.peek(TO, FILE_BLOCK) == want, "{path}");
        // And past the end of the file.
        assert_eq!(r.call(PWRITE, &[fd, last, block, block]), 344, "{path}");
        assert_eq!(r.call(PREAD, &[fd, TO, block, block]), 344, "{path}");
    }
}

/// A thread waits for the disk in the middle of its call, and another gives
/// the descriptor's number to another file: the call ends with its count,
/// and the rest goes to, or comes from, no other file.
#[test]
fn volume_wait_never_goes_on_in_another_file() {
    for nr in [WRITE, PWRITE, READ, PREAD] {
        let mut r = Rig::big();
        let mut fd = r.open("/v/a", O_CREAT);
        let reads = matches!(nr, READ | PREAD);
        if reads {
            assert_eq!(r.call(WRITE, &[fd, FROM, BIG as u64]), BIG as i64);
            fd = r.again(fd, "/v/a");
        }
        let (me, other) = r.two_threads();
        let args = [fd, if reads { TO } else { FROM }, BIG as u64, 0];
        let pc = r.w.cell.regs().pc;
        assert_eq!(r.w.call(nr, &args).1, Outcome::Block);
        let moved = i64::from(r.w.cell.threads.current().done);
        // The other thread puts a file outside the volume in its place.
        assert!(r.w.cell.threads.make_current(other));
        let new = r.open_beside("/other", O_CREAT);
        assert_eq!(r.w.call(WRITE, &[new, FROM, 9000]).0, 9000);
        assert_eq!(r.w.call(LSEEK, &[new, 0, 0]).0, 0);
        assert_eq!(r.w.call(DUP3, &[new, fd, 0]).0, fd as i64);
        r.w.poke(TO, &vec![0xee; BIG]);
        assert!(r.w.cell.threads.make_current(me));
        while r.answer() {}
        r.w.disk_answered();
        let ended = if r.w.cell.regs().pc == pc {
            r.w.cell.regs().gpr[0] as i64
        } else {
            r.w.cell.regs_mut().pc = pc;
            r.w.call(nr, &args).0
        };
        let expected = if moved == 0 { -EBADF } else { moved };
        assert_eq!(ended, expected, "call {nr}, {moved} moved");
        assert!(r.w.peek(TO, BIG) == vec![0xee; BIG], "call {nr}");
        assert_eq!(r.w.call(LSEEK, &[fd, 0, 2]).0, 9000, "call {nr}: its size");
        assert_eq!(r.w.call(PREAD, &[fd, TO, 9000, 0]).0, 9000);
        assert!(r.w.peek(TO, 9000) == data(9000), "call {nr}: its bytes");
    }
}

/// A thread whose call waits for its commit when its descriptor is replaced
/// does not run before the commit: not to its next instruction, nor, if that
/// faults, to a handler that would see the count.
#[test]
fn volume_no_handler_sees_a_count_before_its_commit() {
    let mut r = Rig::big();
    let fd = r.open("/v/a", O_CREAT | O_SYNC);
    let (me, other) = r.two_threads();
    let pc = r.w.cell.regs().pc;
    assert_eq!(r.w.call(WRITE, &[fd, FROM, BIG as u64]).1, Outcome::Block);
    let moved = r.w.cell.threads.current().done as usize;
    assert!(moved > 0);
    assert!(r.w.cell.threads.make_current(other));
    let new = r.open_beside("/other", O_CREAT);
    assert_eq!(r.w.call(DUP3, &[new, fd, 0]).0, fd as i64);
    assert!(r.w.cell.threads.make_current(me));
    while !r.w.cell.threads.current().wait.is_ready() {
        assert!(r.answer(), "a wait for nothing");
        r.w.disk_answered();
    }
    // Its code page is gone.
    let fault = r.w.fault(SIGUSR1, Default::default(), None);
    assert_eq!(fault, Delivered::Handler);
    r.w.call(RT_SIGRETURN, &[]);
    assert_eq!(r.w.cell.regs().gpr[0], moved as u64);
    assert_eq!(r.w.cell.regs().pc, pc, "past its call");
    assert!(r.after_power_loss("/v/a") == data(BIG)[..moved]);
}

/// With `O_SYNC`, the bytes such a call counts are durable when it returns.
#[test]
fn volume_count_of_a_replaced_descriptor_is_durable() {
    let mut r = Rig::big();
    let fd = r.open("/v/a", O_CREAT | O_SYNC);
    let (me, other) = r.two_threads();
    let pc = r.w.cell.regs().pc;
    assert_eq!(r.w.call(WRITE, &[fd, FROM, BIG as u64]).1, Outcome::Block);
    let moved = r.w.cell.threads.current().done as usize;
    assert!(moved > 0);
    assert!(r.w.cell.threads.make_current(other));
    let new = r.open_beside("/other", O_CREAT);
    assert_eq!(r.w.call(DUP3, &[new, fd, 0]).0, fd as i64);
    assert!(r.w.cell.threads.make_current(me));
    assert!(
        !r.w.cell.threads.current().wait.is_ready(),
        "not before the commit"
    );
    while !matches!(r.w.cell.threads.get(me), Some(t) if t.wait.is_ready()) {
        assert!(r.answer(), "a wait for nothing");
        r.w.disk_answered();
    }
    assert_eq!(r.w.cell.regs().gpr[0], moved as u64);
    assert_eq!(r.w.cell.regs().pc, pc, "past its call");
    assert!(r.after_power_loss("/v/a") == data(BIG)[..moved]);
}
