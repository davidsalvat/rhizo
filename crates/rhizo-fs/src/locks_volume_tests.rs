//! Host tests of locks between the cells that share a volume (change
//! `add-file-locks`).

use super::tests::{RDONLY, RW};
use super::*;
use std::sync::{Arc as Rc, Mutex};

const CREATE: OpenFlags = OpenFlags { create: true, ..RW };
const ALL: Range = Range {
    first: 0,
    last: LAST,
    exclusive: true,
};
const PROCESS: Holder = Holder::Process;
const DESCRIPTION: Holder = Holder::Description;

/// The cells woken so far, in order.
type Woken = Rc<Mutex<Vec<u32>>>;

/// A volume's lock that notes who is woken, which is never under it.
struct Noting(Mutex<Tree>, Woken);

impl Lock for Noting {
    fn with(&self, f: &mut dyn FnMut(&mut Tables)) {
        f(self.0.try_lock().expect("never taken twice").tables());
    }

    fn tree(&self, f: &mut dyn FnMut(&mut Tree)) -> bool {
        f(&mut self.0.try_lock().expect("never taken twice"));
        true
    }

    fn copy(&self) -> Option<Box<dyn Lock>> {
        let tree = self.0.try_lock().expect("never taken twice").copy();
        Some(Box::new(Noting(Mutex::new(tree), self.1.clone())))
    }

    fn freed(&self, cell: u32) {
        assert!(self.0.try_lock().is_ok(), "the volume's lock is let go");
        self.1.lock().unwrap().push(cell);
    }
}

fn byte(at: u64) -> Range {
    Range {
        first: at,
        last: at,
        exclusive: true,
    }
}

/// `n` cells, the first the owner of a volume at `/v` that all may write,
/// each with `/v/f` open; the volume, and who was woken.
fn cells(n: usize) -> (Vec<(Fs, Fd)>, Volume, Woken) {
    let woken = Woken::default();
    let mut owner = Fs::new();
    owner.mkdir(None, b"/v").unwrap();
    owner.open(None, b"/v/f", CREATE, 2).unwrap();
    let notes = woken.clone();
    let lock = |t| Box::new(Noting(Mutex::new(Tree::new(t)), notes)) as Box<dyn Lock>;
    let volume = owner.share(b"/v", lock).unwrap();
    let mut all = vec![owner];
    for _ in 1..n {
        let mut fs = Fs::new();
        fs.mount_live(b"/v", &volume, true).unwrap();
        all.push(fs);
    }
    let open = |mut fs: Fs| {
        let fd = fs.open(None, b"/v/f", RW, 2).unwrap();
        (fs, fd)
    };
    (all.into_iter().map(open).collect(), volume, woken)
}

fn take(woken: &Woken) -> Vec<u32> {
    core::mem::take(&mut woken.lock().unwrap())
}

/// Each kind of lock of one cell keeps the others out, is told of as
/// another cell's, and wakes those that wait once it is let go.
#[test]
fn a_lock_holds_against_every_cell() {
    let (mut cells, _, woken) = cells(3);
    let [(a, fa), (b, fb), (c, fc)] = &mut cells[..] else {
        unreachable!()
    };
    a.flock(*fa, Some(true), (1, false)).unwrap();
    assert_eq!(b.flock(*fb, Some(false), (2, true)), Err(Error::Again));
    assert_eq!(b.flock(*fb, Some(false), (2, true)), Err(Error::Again));
    assert_eq!(c.flock(*fc, Some(true), (3, false)), Err(Error::Again));
    assert!(take(&woken).is_empty());
    a.flock(*fa, None, (1, false)).unwrap();
    assert_eq!(take(&woken), [2], "once, and who does not wait never");
    b.flock(*fb, Some(false), (2, true)).unwrap();
    c.flock(*fc, Some(false), (3, true)).unwrap();

    for holder in [PROCESS, DESCRIPTION] {
        a.lock(*fa, holder, byte(5), (1, false)).unwrap();
        b.lock(*fb, holder, byte(6), (2, false)).unwrap();
        assert_eq!(b.lock(*fb, PROCESS, ALL, (2, true)), Err(Error::Again));
        assert_eq!(c.lock(*fc, holder, ALL, (3, true)), Err(Error::Again));
        let held = Held {
            holder,
            elsewhere: true,
            range: byte(5),
        };
        assert_eq!(b.lock_on(*fb, holder, ALL, 2), Ok(Some(held)));
        a.unlock(*fa, holder, ALL, true, 1).unwrap();
        assert_eq!(take(&woken), [2, 3]);
        b.unlock(*fb, holder, ALL, true, 2).unwrap();
        assert!(take(&woken).is_empty());
    }
}

/// A cell's process leaves its ranges in a volume when it closes any
/// descriptor of the file, a description when its last one closes, and
/// others' stay.
#[test]
fn a_close_leaves_the_cell_s_own() {
    let (mut cells, _, _) = cells(2);
    let [(a, fa), (b, fb)] = &mut cells[..] else {
        unreachable!()
    };
    b.lock(*fb, PROCESS, byte(9), (2, false)).unwrap();
    a.lock(*fa, PROCESS, byte(0), (1, false)).unwrap();
    a.lock(*fa, DESCRIPTION, byte(1), (1, false)).unwrap();
    let again = a.open(None, b"/v/f", RDONLY, 0).unwrap();
    a.close(again).unwrap();
    b.lock(*fb, PROCESS, byte(0), (2, false)).unwrap();
    assert_eq!(b.lock(*fb, PROCESS, byte(1), (2, false)), Err(Error::Again));
    a.close(*fa).unwrap();
    b.lock(*fb, PROCESS, byte(1), (2, false)).unwrap();
    *fa = a.open(None, b"/v/f", RW, 2).unwrap();
    assert_eq!(a.lock(*fa, PROCESS, byte(9), (1, false)), Err(Error::Again));
}

/// The locks of a cell that ends, that loses its view or that is suspended
/// are free; what held one fails with `Io`, what held none in a cell that
/// goes on does not.
#[test]
fn a_cell_that_goes_leaves_its_locks() {
    for how in 0..3 {
        for kind in 0..3 {
            let (mut cells, volume, woken) = cells(3);
            let (mut a, fa) = cells.pop().unwrap();
            let idle = a.open(None, b"/v/g", CREATE, 2).unwrap();
            let (b, fb) = &mut cells[1];
            let lock = |fs: &mut Fs, fd, who| match kind {
                0 => fs.flock(fd, Some(true), who),
                1 => fs.lock(fd, PROCESS, ALL, who),
                _ => fs.lock(fd, DESCRIPTION, ALL, who),
            };
            let before = a.charged();
            lock(&mut a, fa, (3, false)).unwrap();
            let room = a.charged() - before;
            assert!(room >= VOLUME_LOCKS_MAX as u64 * 48, "{room}");
            assert_eq!(lock(b, *fb, (2, true)), Err(Error::Again));
            match how {
                0 => drop(a),
                1 => {
                    a.unmount_live(&volume).unwrap();
                    assert_eq!(a.write(fa, b"x", None), Err(Error::Io));
                    assert_eq!(lock(&mut a, fa, (3, false)), Err(Error::Io));
                    assert_eq!(a.charged(), before);
                }
                _ => {
                    a.lose_locks(None);
                    assert_eq!(a.write(fa, b"x", None), Err(Error::Io));
                    assert_eq!(a.write(idle, b"x", None), Ok(1));
                    assert_eq!(a.charged(), before);
                    let fa = a.open(None, b"/v/f", RW, 2).unwrap();
                    assert_eq!(a.write(fa, b"x", None), Ok(1));
                }
            }
            assert_eq!(take(&woken), [2], "{how} {kind}");
            lock(b, *fb, (2, true)).unwrap();
        }
    }
}

/// A copy of a cell does not have its locks: what held one fails with `Io`
/// there, and the cell goes on with them. Nor does a lock taken after the
/// copy was made hold for both.
#[test]
fn a_copy_has_none_of_the_locks() {
    let (mut cells, _, _) = cells(1);
    let (mut a, fa) = cells.pop().unwrap();
    let mut early = a.clone();
    let before = a.charged();
    a.flock(fa, Some(true), (1, false)).unwrap();
    assert_eq!(early.flock(fa, Some(true), (2, false)), Err(Error::Again));
    assert_eq!(early.write(fa, b"x", None), Ok(1), "locks are advice");

    let idle = a.open(None, b"/v/f", RW, 2).unwrap();
    let mut late = a.clone();
    assert!(late.charged() < before + VOLUME_LOCKS_MAX as u64 * 48);
    assert_eq!(late.write(fa, b"x", None), Err(Error::Io));
    assert_eq!(late.write(idle, b"x", None), Ok(1));
    assert_eq!(a.write(fa, b"x", None), Ok(1));
    let again = late.open(None, b"/v/f", RW, 2).unwrap();
    assert_eq!(
        late.flock(again, Some(false), (3, false)),
        Err(Error::Again)
    );
    drop((early, late));
    let other = a.open(None, b"/v/f", RW, 2).unwrap();
    assert_eq!(a.flock(other, Some(true), (1, false)), Err(Error::Again));
}

/// An owner whose view ended goes on with files of its own, in which nobody
/// has a lock; what held one of its own fails with `Io`.
#[test]
fn an_owner_s_own_copy_has_no_locks() {
    let (mut cells, volume, woken) = cells(2);
    let (mut b, fb) = cells.pop().unwrap();
    let (mut a, fa) = cells.pop().unwrap();
    let other = a.open(None, b"/v/f", RW, 2).unwrap();
    a.lock(fa, DESCRIPTION, byte(0), (1, false)).unwrap();
    b.lock(fb, PROCESS, byte(1), (2, false)).unwrap();
    b.flock(fb, Some(true), (2, false)).unwrap();
    drop(a.keep_own(&volume, &mut None).unwrap());
    assert_eq!(a.write(fa, b"x", None), Err(Error::Io));
    a.lock(other, PROCESS, ALL, (1, false)).unwrap();
    a.flock(other, Some(true), (1, false)).unwrap();
    b.lock(fb, PROCESS, byte(0), (2, false)).unwrap();
    assert!(take(&woken).is_empty());
}

/// The files of a view that ended, shared with a copy of the cell until one
/// of them changes them: locks there copy nothing, the copy has none, and a
/// close of what held one wakes who waits, before the files are copied too.
#[test]
fn locks_on_shared_files_copy_nothing() {
    let (mut cells, volume, woken) = cells(1);
    let (mut a, fa) = cells.pop().unwrap();
    let [fb, fc] = [(); 2].map(|()| a.open(None, b"/v/f", RW, 2).unwrap());
    drop(a.keep_own(&volume, &mut None).unwrap());
    a.flock(fa, Some(true), (1, false)).unwrap();
    a.lock(fa, DESCRIPTION, ALL, (1, false)).unwrap();
    let mut copy = a.clone();
    let cost = |fs: &Fs| fs.live(0).volume.cost();
    let shared = cost(&a);
    assert!(shared > 0, "the two share the tree");
    assert_eq!(a.flock(fb, Some(true), (1, true)), Err(Error::Again));
    let held = Held {
        holder: DESCRIPTION,
        elsewhere: false,
        range: ALL,
    };
    assert_eq!(a.lock_on(fb, DESCRIPTION, ALL, 1), Ok(Some(held)));
    assert_eq!(copy.write(fa, b"x", None), Err(Error::Io), "it held one");
    assert_eq!(copy.lock_on(fb, DESCRIPTION, ALL, 2), Ok(None));
    copy.flock(fb, Some(true), (2, false)).unwrap();
    assert!(take(&woken).is_empty());
    a.close(fa).unwrap();
    assert_eq!(take(&woken), [1]);
    a.flock(fb, Some(true), (1, true)).unwrap();
    assert_eq!(cost(&a), shared, "nothing was copied");

    // With files of its own again, the lock is still there.
    assert_eq!(a.write(fb, b"x", None), Ok(1));
    assert_eq!(cost(&a), 0);
    assert_eq!(a.flock(fc, Some(true), (1, false)), Err(Error::Again));
    drop(copy);
    a.close(fb).unwrap();
    a.flock(fc, Some(true), (1, false)).unwrap();
}

/// A view that may only be read gives no lock and tells of none.
#[test]
fn a_reader_gets_no_locks() {
    let (mut cells, volume, _) = cells(1);
    let (owner, fd) = &mut cells[0];
    owner.lock(*fd, PROCESS, ALL, (1, false)).unwrap();
    let mut reader = Fs::new();
    reader.mount_live(b"/v", &volume, false).unwrap();
    let f = reader.open(None, b"/v/f", RDONLY, 0).unwrap();
    let read = Range {
        exclusive: false,
        ..ALL
    };
    for kind in [Some(false), Some(true), None] {
        assert_eq!(reader.flock(f, kind, (2, false)), Err(Error::NoLocks));
    }
    for holder in [PROCESS, DESCRIPTION] {
        assert_eq!(reader.lock(f, holder, read, (2, true)), Err(Error::NoLocks));
        assert_eq!(reader.lock_on(f, holder, read, 2), Err(Error::NoLocks));
        assert_eq!(reader.unlock(f, holder, read, true, 2), Err(Error::NoLocks));
    }
}

/// A cell that waits for locks on two files is woken by either, once.
#[test]
fn a_cell_that_waits_for_two_is_woken_by_either() {
    for freed in 0..2 {
        let (mut cells, _, woken) = cells(3);
        let [(a, fa), (b, fb), (c, fc)] = &mut cells[..] else {
            unreachable!()
        };
        let open = |fs: &mut Fs| fs.open(None, b"/v/g", CREATE, 2).unwrap();
        let held = [*fa, open(a)];
        for fd in held {
            a.flock(fd, Some(true), (1, false)).unwrap();
        }
        for fd in [*fb, open(b)] {
            assert_eq!(b.flock(fd, Some(true), (2, true)), Err(Error::Again));
        }
        assert_eq!(c.flock(*fc, Some(true), (3, true)), Err(Error::Again));
        a.flock(held[freed], None, (1, false)).unwrap();
        assert_eq!(take(&woken), [&[2, 3][..], &[2]][freed]);
        a.flock(held[1 - freed], None, (1, false)).unwrap();
        assert_eq!(take(&woken), [&[][..], &[3]][freed]);
    }
}

/// As many cells as may wait do, and the next is refused, which no freed
/// lock would wake; all are woken by one lock.
#[test]
fn the_waits_have_a_bound() {
    let (mut cells, _, woken) = cells(1026);
    let mut wait = |at: usize| {
        let (fs, fd) = &mut cells[at];
        fs.flock(*fd, Some(true), (at as u32 + 1, at > 0))
    };
    wait(0).unwrap();
    for at in 1..=1024 {
        assert_eq!(wait(at), Err(Error::Again));
    }
    assert_eq!(wait(1025), Err(Error::NoLocks));
    assert_eq!(wait(9), Err(Error::Again), "it waits already");
    drop(cells.remove(0));
    assert!(take(&woken).into_iter().eq(2..=1025));
}

/// The locks of all cells in a volume are bounded too, `flock` ones among
/// them, and one that a cell has can still be let go.
#[test]
fn a_volume_has_a_bound() {
    let (mut cells, _, _) = cells(17);
    for (at, (fs, fd)) in (0..).zip(&mut cells[..16]) {
        for i in 0..VOLUME_LOCKS_MAX as u64 {
            let byte = byte(3 * (16 * i + at));
            fs.lock(*fd, PROCESS, byte, (at as u32 + 1, false)).unwrap();
        }
    }
    let (last, rest) = cells.split_last_mut().unwrap();
    let (fs, fd) = last;
    assert_eq!(fs.flock(*fd, Some(false), (17, true)), Err(Error::NoLocks));
    assert_eq!(
        fs.lock(*fd, PROCESS, byte(1), (17, true)),
        Err(Error::NoLocks)
    );
    let (other, theirs) = &mut rest[0];
    other.unlock(*theirs, PROCESS, byte(0), true, 1).unwrap();
    fs.flock(*fd, Some(false), (17, true)).unwrap();
}

/// A cell locks [`VOLUME_LOCKS_MAX`] ranges in a volume, whatever others
/// lock there, and none of it counts for the owner.
#[test]
fn each_cell_has_its_own_bound() {
    let (mut cells, volume, _) = cells(3);
    let before = volume.charged();
    for (at, (fs, fd)) in (0..).zip(&mut cells) {
        let mut lock = |i: u64| {
            let byte = byte(3 * (4 * i + at));
            fs.lock(*fd, PROCESS, byte, (at as u32 + 1, false))
        };
        for i in 0..VOLUME_LOCKS_MAX as u64 {
            lock(i).unwrap();
        }
        assert_eq!(lock(9999), Err(Error::NoLocks));
        lock(7).unwrap();
    }
    assert_eq!(volume.charged(), before);
}
