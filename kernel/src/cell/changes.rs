//! The host's changes to a cell's files (design D3 of `bound-file-copies`).
//! They copy what the cell shares with its forks, as the cell's own calls
//! do, so the memory is asked for first and a change without it is refused.

use super::*;
use rhizo_fs::{BLOCK, Copies, Error, Files, Kept, Place, Result, Tables};

/// Times a change is tried while other cells take the memory it was given.
const TRIES: usize = 4;

/// Counts `c` against the cell's memory and has `aside` set the memory for
/// it aside, as a cell's call does (`rhizo_abi`'s `take_copy`); returns as
/// much.
pub(super) fn take_copy(
    live: &mut Live,
    c: Copies,
    aside: impl Fn(u64, u64, u64, u64) -> bool,
) -> Option<(u64, u64)> {
    let of = |live: &Live| live.frames.left().saturating_mul(FRAME_SIZE);
    let mut left = of(live);
    if live.fs.may_have_back(left < c.names + c.lent + c.list) {
        live.frames.credit(live.fs.lent_back());
        left = of(live);
    }
    let bytes = c.bytes;
    let ((counted, list), own, kept, holds) = match limited(live) {
        true => {
            let (paid, own, kept) = c.paid_of(left);
            (paid, own, kept, 0)
        }
        false => {
            let holds = live.frames.used() + c.names.div_ceil(FRAME_SIZE);
            ((c.names, 0), 0, 0, holds)
        }
    };
    // Nobody else takes from another cell's limit while it is held.
    let list = match live.frames.account() {
        Some(_) => list,
        None => 0,
    };
    let held = bytes == 0 || aside(bytes - own - kept, own, kept, holds);
    let charged = || match own.div_ceil(FRAME_SIZE) {
        0 => live.frames.charge(counted + list),
        own => {
            let own = live.frames.charge_own(counted + list, own);
            own.map(memory::own_counted).is_some()
        }
    };
    // A cell past its limit is refused more, not what counts already.
    let taken = held && (counted + list == 0 || charged());
    if held && !taken && bytes > 0 {
        memory::release_aside();
    }
    taken.then_some((counted - c.names, list))
}

/// What a change to a cell's files adds to them at most.
#[derive(Clone, Copy)]
pub(super) enum Adds {
    /// Whatever it is: the cell did not ask for it, and its names count
    /// whatever the limit.
    Unasked,
    /// Bytes of names, which are all that counts of it.
    Names(u64),
    /// Bytes of memory, and those of them that count, as in a call of the
    /// cell's own.
    Files((u64, u64)),
}

/// Runs `op`, a change to the files of `live`, held by this CPU: once more
/// with room if it would copy what other cells share. `NoMemory` without the
/// memory `aside` was asked for, and nothing changed. `adds` says what `op`
/// adds at most, which is counted before it is taken.
pub(super) fn change_with<R>(
    live: &mut Live,
    aside: impl Fn(u64, u64, u64, u64) -> bool,
    adds: impl Fn(&Tables) -> Adds,
    op: impl FnMut(&mut Live) -> Result<R>,
) -> Result<R> {
    if live.fs.is_shared() {
        let copies = live.fs.sole().own_copies();
        let (lent, list) = take_copy(live, copies, &aside).ok_or(Error::NoMemory)?;
        live.fs.sole_mut().own_lent(lent);
        if list > 0 {
            live.frames.credit(list);
        }
        memory::release_aside();
    }
    match live.fs.look(adds) {
        // Only a crew's other processes take between a look and the change.
        Adds::Names(most) if live.frames.account().is_some() => {
            change_in_crew(live, aside, most, op)
        }
        Adds::Names(most) if !has_room(live, most) => Err(Error::NoMemory),
        Adds::Names(_) => change_adding(live, aside, Adds::Unasked, op),
        more => change_adding(live, aside, more, op),
    }
}

/// [`change_adding`] `most` bytes of names, out of the way of other cells.
#[cold]
#[inline(never)]
fn change_in_crew<R>(
    live: &mut Live,
    aside: impl Fn(u64, u64, u64, u64) -> bool,
    most: u64,
    op: impl FnMut(&mut Live) -> Result<R>,
) -> Result<R> {
    change_adding(live, aside, Adds::Names(most), op)
}

/// [`change_with`] for a cell with tables of its own, which adds `more`.
#[inline(always)]
fn change_adding<R>(
    live: &mut Live,
    aside: impl Fn(u64, u64, u64, u64) -> bool,
    more: Adds,
    mut op: impl FnMut(&mut Live) -> Result<R>,
) -> Result<R> {
    let (bytes, counted) = match more {
        // What others hold is not given back by writing over it.
        Adds::Files((bytes, _)) if !limited(live) => (bytes, bytes),
        Adds::Files(more) => more,
        Adds::Names(most) => (0, most),
        Adds::Unasked => (0, 0),
    };
    let mut copies: Option<Copies> = None;
    loop {
        let mut need = copies.unwrap_or_default();
        need.bytes += bytes;
        need.names += counted;
        let asked = copies.is_some() || bytes > 0 || counted > 0;
        let (lent, list) = match asked {
            true => take_copy(live, need, &aside).ok_or(Error::NoMemory)?,
            false => (0, 0),
        };
        let (before, gave) = (holds(live), kept(live));
        live.fs.spare(bytes as usize / BLOCK);
        if copies.is_some() {
            let counted = live.fs.on(|t| t.grant());
            live.frames.credit(counted);
            live.fs.lend(lent);
        }
        let done = match more {
            Adds::Files(_) => op(live),
            _ => count_names_of(live, counted, &mut op),
        };
        if copies.is_some() {
            live.fs.on(|t| t.end_grant());
            let back = live.fs.end_lend();
            live.frames.credit(back + list);
        }
        if need.bytes > 0 {
            memory::release_aside();
        }
        if let Adds::Files(_) = more {
            let after = holds(live);
            let gave = (kept(live) - gave) / FRAME_SIZE;
            live.frames.gave_up_files(gave);
            // In one change, so that none of it is promised in between.
            let less = counted + before.saturating_sub(after);
            let more = after.saturating_sub(before);
            match less.checked_sub(more) {
                Some(less) => live.frames.credit(less),
                None => live.frames.bring(more - less),
            }
        }
        // A volume's tables come first, then what is in them.
        match done {
            Err(Error::NoMemory) => {
                copies = Some(live.fs.look(|t| t.copies()));
            }
            done => return done,
        }
    }
}

/// Runs `op`, a change to the files of `live` nobody asked it for, and
/// counts the names it adds or takes: past the limit the cell keeps them and
/// takes nothing more.
pub(super) fn count_names<R>(live: &mut Live, op: impl FnOnce(&mut Live) -> R) -> R {
    count_names_of(live, 0, op)
}

/// [`count_names`], `counted` of the bytes counted already.
fn count_names_of<R>(live: &mut Live, counted: u64, op: impl FnOnce(&mut Live) -> R) -> R {
    let had = live.fs.names() + counted;
    let done = op(live);
    let has = live.fs.names();
    if has > had {
        live.frames.bring(has - had);
    } else if has < had {
        live.frames.credit(had - has);
    }
    done
}

/// Whether `live` has a memory limit.
fn limited(live: &Live) -> bool {
    live.frames.is_limited()
}

/// What the files of `live` count against its memory: without a limit, also
/// what they gave back that others hold, which freed nothing (as a call of
/// the cell counts it, design D3 of `finite-default-limits`). Its tables are
/// its own: a copy's say what its source counts.
fn holds(live: &mut Live) -> u64 {
    debug_assert!(!live.fs.is_shared());
    live.fs.hold() + kept(live)
}

fn kept(live: &mut Live) -> u64 {
    match limited(live) && !live.frames.shares_files() {
        true => 0,
        false => live.fs.kept(),
    }
}

/// [`change_with`] for a cell no other CPU knows yet, or taken out of the
/// scheduler: kept images are dropped if that is what it takes.
pub(super) fn change<R>(live: &mut Live, op: impl FnMut(&mut Live) -> Result<R>) -> Result<R> {
    memory::beside(|| change_with(live, image::set_aside, |_| Adds::Unasked, op))
}

/// Has `live`, taken out of the scheduler, count what a child sharing its
/// files makes it count: it may read the reply to its request while the child
/// does. `false`, counting nothing, if its memory limit has no room.
pub(super) fn count_tables(live: &mut Live) -> bool {
    if live.fs.is_shared() && change(live, |_| Ok(())).is_err() {
        return false;
    }
    let Live { fs, frames, .. } = live;
    let count = |bytes| bytes == 0 || frames.charge(bytes);
    fs.one().is_none_or(|fs| fs.count_own(count))
}

/// Puts `kept` at `place` of the `/run/rhizo` of `child`, which no other CPU
/// knows yet, as [`Host::put_entry`] does.
pub(super) fn put_entry(child: &mut Live, place: Place<'_>, kept: Kept) -> Result<()> {
    let adds = |t: &Tables| Adds::Names(t.rhizo_put_cost(place));
    memory::beside(|| {
        change_with(child, image::set_aside, adds, |l| {
            l.fs.on(|t| t.rhizo_put(place, kept))
        })
    })
}

/// Whether the limit of `live` has room for `bytes` more of names, which a
/// change that [adds](Adds) them counts first.
pub(super) fn has_room(live: &Live, bytes: u64) -> bool {
    let (heap, used) = (live.frames.heap(), live.frames.used());
    let more = (heap + bytes).div_ceil(FRAME_SIZE) - heap.div_ceil(FRAME_SIZE);
    used + more <= live.frames.limit()
}

/// Sets memory aside for what `n` copies of `fs` take of their own as they
/// are made, if its cell holds sockets, which each copy names its own, or
/// asked for locks in a volume, which no copy has, or with `handles`
/// ([`Host::holds_handles`]): their tables and `/run/rhizo`,
/// and their records, which the heap takes meanwhile. Let go of when
/// dropped; `None` without the memory. `within`: a cell with a memory limit
/// asks ([`hold_past_limit`]).
#[cold]
#[inline(never)]
pub(super) fn hold_for_copies(fs: &Fs, handles: bool, n: usize, within: bool) -> Option<Aside> {
    // Most cells have none of these: what the copies take is not worked out.
    if !(handles || fs.has_sockets() || fs.locks_volumes()) {
        return Some(Aside::NONE);
    }
    let bytes = n as u64 * (fs.rhizo_cost() + size_of::<Live>() as u64);
    match within {
        true => hold_past_limit(bytes),
        false => hold(bytes),
    }
}

/// [`hold`] of what the kernel needs beside the memory limit of the cell
/// that asks: of what is free or else of the kernel's reserve, down to a
/// quarter of it, and refused past that. Nothing kept loaded is dropped for
/// it (design D5 of `drop-only-what-serves`).
pub(crate) fn hold_past_limit(bytes: u64) -> Option<Aside> {
    let held = |spare| memory::set_aside_step(bytes, spare).then_some(Aside(true));
    let free = || held(false).or_else(|| crate::heap::trimmed_for(|| held(false)));
    memory::after_report(|| free().or_else(|| held(true)))
}

/// Sets `bytes` aside for what the kernel is about to make, until what this
/// returns is dropped; `None` without the memory.
pub(crate) fn hold(bytes: u64) -> Option<Aside> {
    image::set_aside(bytes, 0, 0, 0).then_some(Aside(true))
}

/// [`hold`] of `bytes` for the next thing a step makes, in place of what it
/// held for the last one and did not take; whether there is the memory. A
/// step that asks so keeps an [`Aside::of_steps`].
pub(super) fn hold_next(bytes: u64) -> bool {
    memory::release_aside();
    image::set_aside(bytes, 0, 0, 0)
}

/// What a cell with a memory limit is suspended or restored with beyond what
/// the limit leaves it, out of the kernel's reserve: at its limit it still
/// is, beside a cell that took all it could (design D1 of
/// `resume-files-once`).
pub(super) const SPARE: u64 = 64 << 10;

/// [`hold`] for a cell for which a memory limit has `left` bytes set aside,
/// `None` without one.
pub(super) fn hold_own(bytes: u64, left: Option<u64>) -> Option<Aside> {
    hold_sparing(bytes, left, SPARE)
}

/// [`hold_own`] with at most `spare` out of the kernel's reserve.
pub(super) fn hold_sparing(bytes: u64, left: Option<u64>, spare: u64) -> Option<Aside> {
    let own = left.map_or(0, |left| bytes.min(left));
    let spare = left.map_or(0, |_| (bytes - own).min(spare));
    match bytes {
        0 => Some(Aside::NONE),
        _ => hold_beside(bytes - own - spare, own, spare),
    }
}

/// [`hold_own`] for a live cell. In a crew what comes out of its limit, which
/// another process may take, is counted before it is relied on: those bytes are
/// for the caller to credit before it lets go. `hold` is `hold_own`.
pub(super) fn hold_live(
    meter: &Meter,
    bytes: u64,
    hold: impl Fn(u64, Option<u64>) -> Option<Aside>,
) -> Option<(Aside, u64)> {
    let left = || (meter.is_limited()).then(|| meter.left().saturating_mul(FRAME_SIZE));
    if meter.account().is_none() {
        return Some((hold(bytes, left())?, 0));
    }
    // What another took meanwhile is left out as it looks again.
    for _ in 0..TRIES {
        let left = left();
        let aside = hold(bytes, left)?;
        let own = bytes.min(left.unwrap_or(0));
        if let Some(n) = meter.charge_own(own, own.div_ceil(FRAME_SIZE)) {
            memory::own_counted(n);
            return Some((aside, own));
        }
    }
    None
}

/// [`hold`] of `bytes`, of `own` that the limit of a cell has set aside
/// already, and of `spare` of the kernel's reserve.
pub(super) fn hold_beside(bytes: u64, own: u64, spare: u64) -> Option<Aside> {
    image::set_aside(bytes, own, spare, 0).then_some(Aside(true))
}

/// `snapshot` as bytes that stand alone; `None` without the memory for them.
#[cfg_attr(
    not(any(feature = "ktest", feature = "control")),
    allow(dead_code, reason = "used by in-kernel tests and the control kernel")
)]
pub(crate) fn exported(snapshot: &Snapshot) -> Option<Vec<u8>> {
    let _aside = hold(export_room(snapshot))?;
    Some(snapshot.export(&DirectMap, crate::arch::mem::crc32c))
}

/// What writing `snapshot` as a file takes: the file, and a note of each page.
pub(crate) fn export_room(snapshot: &Snapshot) -> u64 {
    snapshot.held_bytes() + snapshot.pages() as u64 + 4
}

/// The handles `snapshot` records; `None` without the memory for them.
#[cfg_attr(
    not(any(feature = "ktest", feature = "control")),
    allow(dead_code, reason = "used by in-kernel tests and the control kernel")
)]
pub(crate) fn recorded_handles(snapshot: &Snapshot) -> Option<rhizo_snapshot::Handles> {
    if !snapshot.has_handles() {
        return Some(rhizo_snapshot::Handles::default());
    }
    let _aside = hold(snapshot.handles_room())?;
    Some(snapshot.handles())
}

/// Memory this CPU holds for copies, if any ([`memory::set_aside`]).
pub(crate) struct Aside(bool);

impl Aside {
    /// None held.
    pub(super) const NONE: Self = Self(false);

    /// What this CPU [holds next](hold_next) goes back when this is dropped.
    pub(super) fn of_steps() -> Self {
        Self(true)
    }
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
        op: impl FnMut(&mut Live) -> Result<R>,
    ) -> Option<Result<R>> {
        self.change_counted(id, |_| Adds::Unasked, op)
    }

    /// Puts `kept` at `place` of live cell `id`'s `/run/rhizo` at a cell's
    /// request: `NoMemory`, with nothing changed, if `id` has no room for it.
    pub(super) fn put_entry(
        &mut self,
        id: u32,
        place: Place<'_>,
        kept: Kept,
    ) -> Option<Result<()>> {
        let adds = |t: &Tables| Adds::Names(t.rhizo_put_cost(place));
        self.change_counted(id, adds, |l| l.fs.on(|t| t.rhizo_put(place, kept)))
    }

    /// [`change_files`](Self::change_files) for a change that adds at most
    /// what `adds` says.
    pub(super) fn change_counted<R>(
        &mut self,
        id: u32,
        adds: impl Fn(&Tables) -> Adds,
        mut op: impl FnMut(&mut Live) -> Result<R>,
    ) -> Option<Result<R>> {
        for _ in 0..TRIES {
            let lacked = core::cell::Cell::new(None);
            let aside = |bytes, own, kept, holds| {
                let held = memory::set_aside(bytes, own, kept, holds);
                if !held {
                    lacked.set(Some((bytes, own, kept, holds)));
                }
                held
            };
            let done = self.with_live(id, |l| change_with(l, aside, &adds, &mut op))?;
            match lacked.get() {
                Some((bytes, own, kept, holds)) if image::set_aside(bytes, own, kept, holds) => {
                    memory::release_aside()
                }
                _ => return Some(done),
            }
        }
        Some(Err(Error::NoMemory))
    }
}
