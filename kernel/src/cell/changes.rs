//! The host's changes to a cell's files (design D3 of `bound-file-copies`).
//! They copy what the cell shares with its forks, as the cell's own calls
//! do, so the memory is asked for first and a change without it is refused.

use super::*;
use rhizo_fs::{Error, Result};

/// Times a change is tried while other cells take the memory it was given.
const TRIES: usize = 4;

/// Counts `counted` bytes against the cell's memory and has `aside` set
/// memory aside for a copy of `bytes`, as a cell's call does (`rhizo_abi`'s
/// `take_copy`).
fn take(live: &Live, (bytes, counted): (u64, u64), aside: impl Fn(u64, u64) -> bool) -> bool {
    let limited = live.frames.limit() < Quota::NONE.frames();
    let own = if limited { counted.min(bytes) } else { 0 };
    let held = bytes == 0 || aside(bytes - own, own);
    let taken = held && live.frames.charge(counted);
    if held && !taken {
        memory::release_aside();
    }
    taken
}

/// Runs `op`, a change to the files of `live`, held by this CPU: once more
/// with room if it would copy what other cells share. `NoMemory` without the
/// memory `aside` was asked for, and nothing changed.
fn change_with<R>(
    live: &mut Live,
    aside: impl Fn(u64, u64) -> bool,
    mut op: impl FnMut(&mut Live) -> Result<R>,
) -> Result<R> {
    if live.fs.is_shared() {
        if !take(live, live.fs.own_cost(), &aside) {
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
    if !take(live, (c.bytes, c.names), &aside) {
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

/// Sets memory aside for the tables `n` copies of `fs` take as they are
/// made, each naming its own sockets; let go of when dropped. `None`
/// without the memory.
#[inline]
pub(super) fn hold_for_sockets(fs: &Fs, n: usize) -> Option<Aside> {
    match fs.has_sockets() {
        false => Some(Aside::NONE),
        true => hold(n as u64 * fs.rhizo_cost()),
    }
}

fn hold(bytes: u64) -> Option<Aside> {
    image::set_aside(bytes, 0).then_some(Aside(true))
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
    /// As [`hold_for_sockets`], for what [`Host::copy_handles`] changes in
    /// `copies` of cell `source`, if it holds a handle: their tables and
    /// `/run/rhizo`, before they enter the tree. Called once cells have
    /// handles, off the path of copies without them.
    #[cold]
    #[inline(never)]
    pub(super) fn hold_for_handles(&mut self, source: u32, copies: &[Box<Live>]) -> Option<Aside> {
        let holds = self.with_handles(|net, _, grants| {
            net.kernel_rights(source) != 0 || grants.held_by(source).next().is_some()
        });
        match holds {
            false => Some(Aside::NONE),
            true => hold(copies.iter().map(|c| c.fs.rhizo_cost()).sum()),
        }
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
            let aside = |bytes, own| {
                let held = memory::set_aside(bytes, own);
                if !held {
                    lacked.set(Some((bytes, own)));
                }
                held
            };
            let done = self.with_live(id, |l| change_with(l, aside, &mut op))?;
            match lacked.get() {
                Some((bytes, own)) if image::set_aside(bytes, own) => memory::release_aside(),
                _ => return Some(done),
            }
        }
        Some(Err(Error::NoMemory))
    }
}
