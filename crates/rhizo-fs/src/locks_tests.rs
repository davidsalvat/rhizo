//! Host tests of locks on a cell's own files (change `add-file-locks`).

use super::tests::{RDONLY, RW};
use super::*;
use proptest::prelude::*;
use std::collections::BTreeMap as Map;

const CREATE: OpenFlags = OpenFlags { create: true, ..RW };

fn range(first: u64, last: u64, exclusive: bool) -> Range {
    Range {
        first,
        last,
        exclusive,
    }
}

/// The cell that asks, which matters in a volume only, and does not wait.
const ME: (u32, bool) = (7, false);

/// What [`Tables::lock_on`] finds, none of it another cell's.
fn on(fs: &mut Fs, fd: Fd, holder: Holder, range: Range) -> Result<Option<(Holder, Range)>> {
    let held = fs.lock_on(fd, holder, range, ME.0)?;
    assert!(held.is_none_or(|h| !h.elsewhere));
    Ok(held.map(|h| (h.holder, h.range)))
}

/// Two descriptions of `/f`, and a duplicate of the first.
fn files() -> (Fs, [Fd; 3]) {
    let mut fs = Fs::new();
    let a = fs.open(None, b"/f", CREATE, 2).unwrap();
    let b = fs.open(None, b"/f", RW, 2).unwrap();
    let dup = fs.dup(a, 0, false, false).unwrap();
    (fs, [a, b, dup])
}

/// `flock` locks belong to the description: a duplicate shares one, another
/// is kept out until the last descriptor closes, and a change of kind that
/// fails loses the lock, as on Linux.
#[test]
fn flock_is_the_descriptions() {
    let (mut fs, [a, b, dup]) = files();
    fs.flock(a, Some(true), ME).unwrap();
    fs.flock(dup, Some(true), ME).unwrap();
    assert_eq!(fs.flock(b, Some(false), ME), Err(Error::Again));
    assert_eq!(fs.status_flags(a), Ok(2), "not shown by F_GETFL");
    let seen = fs.changes();
    fs.close(a).unwrap();
    assert_eq!(fs.flock(b, Some(true), ME), Err(Error::Again));
    assert_eq!(fs.changes(), seen, "nobody is woken for nothing");
    fs.close(dup).unwrap();
    assert!(fs.changes() > seen, "who waits looks again");
    fs.flock(b, Some(false), ME).unwrap();
    let c = fs.open(None, b"/f", RDONLY, 0).unwrap();
    fs.flock(c, Some(false), ME).unwrap();
    assert_eq!(fs.flock(b, Some(true), ME), Err(Error::Again));
    fs.flock(c, Some(true), ME).unwrap();
    fs.flock(c, None, ME).unwrap();
    fs.flock(b, Some(true), ME).unwrap();
    assert_eq!(
        fs.flock(0, Some(true), ME),
        Err(Error::Invalid),
        "the console"
    );
}

/// The process leaves its ranges on a file when it closes any descriptor
/// of it, a description when its last one closes.
#[test]
fn ranges_go_as_posix_has_it() {
    let (mut fs, [a, b, dup]) = files();
    let other = fs.open(None, b"/g", CREATE, 2).unwrap();
    let all = range(0, LAST, true);
    fs.lock(a, Holder::Process, range(0, 9, true), ME).unwrap();
    fs.lock(other, Holder::Process, all, ME).unwrap();
    fs.lock(b, Holder::Process, range(5, 20, true), ME).unwrap();
    let held = (Holder::Process, range(0, 20, true));
    assert_eq!(on(&mut fs, a, Holder::Description, all), Ok(Some(held)));
    assert_eq!(on(&mut fs, a, Holder::Process, all), Ok(None));
    fs.lock(a, Holder::Description, range(30, 39, false), ME)
        .unwrap();
    assert_eq!(
        fs.lock(b, Holder::Description, range(39, 39, true), ME),
        Err(Error::Again)
    );
    let c = fs.open(None, b"/f", RDONLY, 0).unwrap();
    assert_eq!(
        fs.lock(c, Holder::Process, range(50, 50, true), ME),
        Err(Error::BadFd),
        "a write lock without writing"
    );
    fs.close(c).unwrap();
    fs.close(a).unwrap();
    let held = (Holder::Description, range(30, 39, false));
    assert_eq!(on(&mut fs, b, Holder::Description, all), Ok(Some(held)));
    fs.close(dup).unwrap();
    assert_eq!(on(&mut fs, b, Holder::Description, all), Ok(None));
    let held = (Holder::Process, all);
    assert_eq!(on(&mut fs, other, Holder::Description, all), Ok(Some(held)));
}

/// Locks count against the cell while it holds them, and past
/// [`LOCKS_MAX`] a call fails and changes nothing.
#[test]
fn locks_are_bounded_and_counted() {
    let (mut fs, [a, ..]) = files();
    let before = fs.charged();
    let lock = |fs: &mut Fs, i: u64| fs.lock(a, Holder::Process, range(4 * i, 4 * i + 2, true), ME);
    for i in 0..LOCKS_MAX as u64 {
        lock(&mut fs, i).unwrap();
        let counted = fs.charged() - before;
        let takes = fs.locks.capacity() as u64 * size_of::<locks::Lock>() as u64;
        assert!(takes <= counted, "{takes} bytes, {counted} counted");
    }
    assert_eq!(lock(&mut fs, 5000), Err(Error::NoLocks));
    lock(&mut fs, 7).unwrap();
    assert_eq!(fs.charged() - before, LOCKS_MAX as u64 * 48);
    let middle = range(1, 1, false);
    assert_eq!(
        fs.unlock(a, Holder::Process, middle, true, ME.0),
        Err(Error::NoLocks)
    );
    let half = range(0, 4 * 500 - 1, false);
    fs.unlock(a, Holder::Process, half, false, ME.0).unwrap();
    assert!(fs.locks.capacity() * size_of::<locks::Lock>() <= (fs.charged() - before) as usize);
    fs.unlock(a, Holder::Process, range(0, LAST, false), false, ME.0)
        .unwrap();
    assert_eq!(fs.charged(), before);
}

/// A copy has the same locks on its own files; a snapshot keeps those of
/// `flock` and no range; forged ones are refused.
#[test]
fn copies_and_snapshots() {
    let (mut fs, [a, b, _]) = files();
    fs.flock(a, Some(true), ME).unwrap();
    fs.lock(a, Holder::Process, range(0, 9, true), ME).unwrap();
    let mut copy = fs.clone();
    assert_eq!(copy.flock(b, Some(true), ME), Err(Error::Again));
    copy.flock(a, None, ME).unwrap();
    copy.flock(b, Some(true), ME).unwrap();
    assert_eq!(
        fs.flock(b, Some(true), ME),
        Err(Error::Again),
        "not its copy's"
    );
    let encoded = |fs: &Fs| {
        let mut bytes = Vec::new();
        fs.encode(&mut bytes);
        bytes
    };
    let mut back = Fs::decode(&encoded(&fs)).unwrap();
    assert_eq!(back.flock(b, Some(false), ME), Err(Error::Again));
    let all = range(0, LAST, true);
    assert_eq!(on(&mut back, b, Holder::Description, all), Ok(None));

    let (shared, exclusive) = (1 << 28, 1 << 29);
    let null = fs.open(None, b"/dev/null", RW, 2).unwrap();
    let forged = |fd: Fd, bits: u32| {
        let mut fs = fs.clone();
        fs.desc_mut(fd).unwrap().flags |= bits;
        Fs::decode(&encoded(&fs)).is_err()
    };
    assert!(!forged(b, 0));
    assert!(forged(b, shared), "beside an exclusive one");
    assert!(forged(b, exclusive), "two exclusive ones");
    assert!(forged(a, shared), "both kinds at once");
    assert!(forged(null, shared), "on a device");
    assert!(forged(0, exclusive), "on the console");
}

/// Files with locks are not shared with other cells yet.
#[test]
fn a_locked_directory_is_not_shared() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/d").unwrap();
    let f = fs.open(None, b"/d/f", CREATE, 2).unwrap();
    for held in [true, false] {
        match held {
            true => fs.flock(f, Some(false), ME).unwrap(),
            false => {
                fs.flock(f, None, ME).unwrap();
                fs.lock(f, Holder::Process, range(0, 0, true), ME).unwrap();
            }
        }
        let shared = fs.share(b"/d", |_| unreachable!("refused first"));
        assert_eq!(shared.map(drop), Err(Error::Busy));
    }
}

proptest! {
    /// A saved file with any lock bits on its descriptions is read only if a
    /// cell could have left them: refused if a device, the console or a
    /// file twice over has them.
    #[test]
    fn forged_flocks_are_refused(bits in prop::collection::vec(prop_oneof![9 => Just(0u32), 1 => 1..4u32], 7)) {
        let (mut fs, [a, b, dup]) = files();
        fs.close(dup).unwrap();
        let c = fs.open(None, b"/f", RDONLY, 0).unwrap();
        let g = fs.open(None, b"/g", CREATE, 2).unwrap();
        let null = fs.open(None, b"/dev/null", RW, 2).unwrap();
        let (pipe, _) = fs.pipe(false, false).unwrap();
        let fds = [a, b, c, g, null, pipe, 0];
        for (&fd, &bits) in fds.iter().zip(&bits) {
            fs.desc_mut(fd).unwrap().flags |= bits << 28;
        }
        let mut bytes = Vec::new();
        fs.encode(&mut bytes);
        let on_f = &bits[..3];
        let alone = !on_f.contains(&2) || on_f.iter().filter(|&&b| b != 0).count() == 1;
        let legal = alone && !bits.contains(&3) && bits[4..] == [0; 3];
        prop_assert_eq!(Fs::decode(&bytes).is_ok(), legal);
    }

    /// Against a model of one entry for each byte and holder.
    #[test]
    fn ranges_are_the_bytes_locked(
        ops in prop::collection::vec(
            (0..3usize, 0..24u64, 0..8u64, prop::option::of(any::<bool>())), 1..60)
    ) {
        let (mut fs, [a, b, _]) = files();
        let holders = [
            (a, Holder::Process),
            (a, Holder::Description),
            (b, Holder::Description),
        ];
        let mut model: Map<(u64, usize), bool> = Map::new();
        for (who, first, len, take) in ops {
            let (fd, holder) = holders[who];
            let asked = range(first, first + len, take == Some(true));
            let bytes = first..=first + len;
            let excluded = |model: &Map<(u64, usize), bool>| {
                model.iter().any(|(&(at, by), &excl)| {
                    by != who && bytes.contains(&at) && (excl || asked.exclusive)
                })
            };
            match take {
                None => {
                    fs.unlock(fd, holder, asked, true, ME.0).unwrap();
                    model.retain(|(at, by), _| *by != who || !bytes.contains(at));
                }
                Some(_) if excluded(&model) => {
                    prop_assert_eq!(fs.lock(fd, holder, asked, ME), Err(Error::Again));
                    let (_, held) = on(&mut fs, fd, holder, asked).unwrap().unwrap();
                    prop_assert!(held.first <= asked.last && asked.first <= held.last);
                    let first = model.iter().find(|&(&(at, by), &excl)| {
                        by != who && bytes.contains(&at) && (excl || asked.exclusive)
                    });
                    prop_assert_eq!(held.first.max(asked.first), first.unwrap().0.0);
                }
                Some(exclusive) => {
                    prop_assert_eq!(on(&mut fs, fd, holder, asked), Ok(None));
                    fs.lock(fd, holder, asked, ME).unwrap();
                    model.extend(bytes.map(|at| ((at, who), exclusive)));
                }
            }
            // As few ranges as the model has runs.
            let runs = model.iter().filter(|&(&(at, by), excl)| {
                at == 0 || model.get(&(at - 1, by)) != Some(excl)
            });
            prop_assert_eq!(fs.locks.len(), runs.count());
            for at in 0..33 {
                for (who, &(fd, holder)) in holders.iter().enumerate() {
                    let free = !model.iter().any(|(&(m, by), _)| m == at && by != who);
                    let on = on(&mut fs, fd, holder, range(at, at, true)).unwrap();
                    prop_assert_eq!(on.is_none(), free);
                }
            }
        }
    }
}
