//! The host's changes to a cell's files (design D3 of `bound-file-copies`).
//! They copy what the cell shares with its forks, as the cell's own calls
//! do, so the memory is asked for first and a change without it is refused.

use super::*;
use rhizo_fs::{Error, Result};

/// Times a change is tried while other cells take the memory it was given.
const TRIES: usize = 4;

/// Counts `counted` bytes against the cell's memory and has `aside` set
/// memory aside for a copy of `bytes`, as a cell's call does (`rhizo_abi`'s
/// `take_copy`): `queue` of them were counted with a pipe.
fn take(
    live: &Live,
    (bytes, counted, queue): (u64, u64, u64),
    aside: impl Fn(u64, u64, u64) -> bool,
) -> bool {
    let limited = live.frames.limit() < Quota::NONE.frames();
    let (own, holds) = match limited {
        true => ((counted + queue).min(bytes), 0),
        false => (0, live.frames.used() + counted.div_ceil(FRAME_SIZE)),
    };
    let held = bytes == 0 || aside(bytes - own, own, holds);
    let taken = held && live.frames.charge(counted);
    if held && !taken {
        memory::release_aside();
    }
    taken
}

/// Runs `op`, a change to the files of `live`, held by this CPU: once more
/// with room if it would copy what other cells share. `NoMemory` without the
/// memory `aside` was asked for, and nothing changed.
pub(super) fn change_with<R>(
    live: &mut Live,
    aside: impl Fn(u64, u64, u64) -> bool,
    mut op: impl FnMut(&mut Live) -> Result<R>,
) -> Result<R> {
    if live.fs.is_shared() {
        let (bytes, counted) = live.fs.own_cost();
        if !take(live, (bytes, counted, 0), &aside) {
            return Err(Error::NoMemory);
        }
        live.fs.own();
        memory::release_aside();
    }
    match op(live) {
        Err(Error::NoMemory) => {}
        done => return done,
    }
    let c = live.fs.copies();
    if !take(live, (c.bytes, c.names, c.queue), &aside) {
        return Err(Error::NoMemory);
    }
    live.fs.grant();
    let done = op(live);
    live.fs.end_grant();
    memory::release_aside();
    done
}

/// [`change_with`] for a cell no other CPU knows yet, or taken out of the
/// scheduler: kept images are dropped if that is what it takes.
pub(super) fn change<R>(live: &mut Live, op: impl FnMut(&mut Live) -> Result<R>) -> Result<R> {
    change_with(live, image::set_aside, op)
}

/// Sets memory aside for what `n` copies of `fs` take of their own as they
/// are made, if its cell holds sockets, which each copy names its own, or
/// with `handles` ([`Host::holds_handles`]): their tables and `/run/rhizo`,
/// and their records, which the heap takes meanwhile. Let go of when
/// dropped; `None` without the memory.
#[cold]
#[inline(never)]
pub(super) fn hold_for_copies(fs: &Fs, handles: bool, n: usize) -> Option<Aside> {
    match handles || fs.has_sockets() {
        false => Some(Aside::NONE),
        true => hold(n as u64 * (fs.rhizo_cost() + size_of::<Live>() as u64)),
    }
}

fn hold(bytes: u64) -> Option<Aside> {
    image::set_aside(bytes, 0, 0).then_some(Aside(true))
}

/// Memory this CPU holds for copies, if any ([`memory::set_aside`]).
pub(super) struct Aside(bool);

impl Aside {
    /// None held.
    pub(super) const NONE: Self = Self(false);
}

impl Drop for Aside {
    #[inline]
    fn drop(&mut self) {
        if self.0 {
            memory::release_aside();
        }
    }
}

impl Host {
    /// Whether cell `id` holds a handle, whose entry changes in its copies
    /// ([`copy_handles`](Self::copy_handles)). Called once cells have
    /// handles, off the path of copies without them.
    #[cold]
    #[inline(never)]
    pub(super) fn holds_handles(&mut self, id: u32) -> bool {
        self.with_handles(|_, _, grants| grants.held_by(id).next().is_some())
    }

    /// Runs `op`, a change to live cell `id`'s files, as [`change`] does;
    /// `None` if it is not live. Under the host's lock only the allocator is
    /// asked; what gives memory back is waited for outside it.
    pub(super) fn change_files<R>(
        &mut self,
        id: u32,
        mut op: impl FnMut(&mut Live) -> Result<R>,
    ) -> Option<Result<R>> {
        for _ in 0..TRIES {
            let lacked = core::cell::Cell::new(None);
            let aside = |bytes, own, holds| {
                let held = memory::set_aside(bytes, own, holds);
                if !held {
                    lacked.set(Some((bytes, own, holds)));
                }
                held
            };
            let done = self.with_live(id, |l| change_with(l, aside, &mut op))?;
            match lacked.get() {
                Some((bytes, own, holds)) if image::set_aside(bytes, own, holds) => {
                    memory::release_aside()
                }
                _ => return Some(done),
            }
        }
        Some(Err(Error::NoMemory))
    }
}
