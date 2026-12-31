//! Handles in the host (spec `cell-hierarchy`, design D8 to D10 of
//! `add-cell-hierarchy`, task 2.5): the grant table beside the cell tree
//! and what system calls on any CPU reach of them, the host's grants and
//! revocations, control handles as authority over a cell, the input and
//! output cell handles carry, and what a cell's end does to its handles.
//!
//! The sockets' lock ([`NET`]) guards the grant table, which system calls
//! and the host change, and the tree against the host's changes while
//! other CPUs run cells, whose calls read it: a call that moves handles
//! already holds that lock, and takes no other. The host reads its tree
//! without a lock: it is its only writer.

use super::*;
use core::cell::UnsafeCell;
use core::sync::atomic::AtomicUsize;
use rhizo_cap::{Actor, Ask, Change, Error as CapError, Grants, Label, Object, Rights, Tree};

/// The tree of a host ([`Host::tree`]): read by the host without a lock,
/// changed only through [`Host::tree_mut`], read by system calls under
/// the sockets' lock.
pub(super) struct TreeCell(UnsafeCell<Tree>);

impl core::fmt::Debug for TreeCell {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.get().fmt(f)
    }
}

impl TreeCell {
    pub(super) fn new() -> Self {
        Self(UnsafeCell::new(Tree::new()))
    }

    /// The tree.
    pub(super) fn get(&self) -> &Tree {
        // SAFETY: the tree changes only through `Host::tree_mut` (or
        // `get_mut`), which needs the host borrowed uniquely, so no
        // reference from here lives across a change on this CPU; other
        // CPUs only read it, while they hold the sockets' lock, which
        // `tree_mut` takes while they run cells.
        unsafe { &*self.0.get() }
    }

    /// The tree, with nobody else reaching it: no other CPU runs cells.
    pub(super) fn get_mut(&mut self) -> &mut Tree {
        self.0.get_mut()
    }
}

/// The grant table of a host ([`Host::grants`]): reached only under the
/// sockets' lock, by the host and by system calls alike.
pub(super) struct GrantsCell(UnsafeCell<Grants>);

impl core::fmt::Debug for GrantsCell {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GrantsCell").finish_non_exhaustive()
    }
}

impl GrantsCell {
    pub(super) fn new() -> Self {
        Self(UnsafeCell::new(Grants::new()))
    }

    /// The table, to whoever holds the sockets' lock: dereference it only
    /// while holding it, and make no other reference to it meanwhile.
    fn ptr(&self) -> *mut Grants {
        self.0.get()
    }

    /// The table, read under the sockets' lock.
    fn read<R>(&self, f: impl FnOnce(&Grants) -> R) -> R {
        NET.with(|_| {
            // SAFETY: the table is reached only under the sockets' lock,
            // held here for as long as `f` reads it.
            f(unsafe { &*self.ptr() })
        })
    }
}

/// The tree and grant table of the host whose cells run now (0: none),
/// lent by [`Host::lend`] for its runs: system calls reach them there.
static TREE_AT: AtomicUsize = AtomicUsize::new(0);
static GRANTS_AT: AtomicUsize = AtomicUsize::new(0);

/// Whether any cell ever had handle state in the kernel (a grant, an
/// inbox, an endpoint the kernel holds): until then a cell's end has no
/// handles to drop.
static HANDLES: AtomicBool = AtomicBool::new(false);
/// Whether the kernel holds an endpoint for some cell's observer: only
/// then does a cell's output go anywhere but its console.
static OBSERVED: AtomicBool = AtomicBool::new(false);
/// Whether any cell ever had handle state in the kernel.
pub(super) fn any_handles() -> bool {
    HANDLES.load(Ordering::Relaxed)
}

/// Cells `ended` ended and nobody can count the channels they made
/// (`rhizo_net::Net::shut_channels`).
pub(super) fn shut_channels(ended: &[u32]) {
    if any_handles() {
        with_net(|net| ended.iter().for_each(|&c| net.shut_channels(c)));
    }
}

/// The cell benchmarks: the only host that made handles went with all of
/// them, so cells end as they did before it, with no handles to drop, and
/// the figures measured after it are those measured without it (change
/// `index-grants-per-cell`).
#[cfg(feature = "bench-cell")]
pub(super) fn no_handles_left() {
    HANDLES.store(false, Ordering::Relaxed);
    OBSERVED.store(false, Ordering::Relaxed);
}

/// The tree and grant table lent for the current run, if any.
fn lent() -> Option<(&'static TreeCell, &'static GrantsCell)> {
    let (tree, grants) = (
        TREE_AT.load(Ordering::Acquire),
        GRANTS_AT.load(Ordering::Acquire),
    );
    if tree == 0 || grants == 0 {
        return None;
    }
    // SAFETY: `Host::lend` stores the addresses of its own fields before
    // it runs cells, and the host neither moves nor drops while cells run
    // (it is borrowed by `run` or `step` throughout); every system call
    // runs inside such a run.
    Some(unsafe { (&*(tree as *const TreeCell), &*(grants as *const GrantsCell)) })
}

/// The tree lent for the current run: read it only under the sockets' lock.
pub(super) fn lent_tree() -> Option<&'static Tree> {
    lent().map(|(tree, _)| tree.get())
}

/// The kernel's sockets as a system call reaches them: locked the first
/// time the call uses them, until the call ends (design D1 of
/// `split-sockets-lock`), with their change count then. Their lock guards
/// the tree and the grant table too.
pub(super) type CallState = (rhizo_core::sync::Guard<'static, Net>, u64);

/// The sockets for a call that uses them for the first time. Out of line:
/// at each use of [`CallNet`] it would make the calls' own code too large to
/// be inlined.
#[inline(never)]
fn first_use() -> CallState {
    let net = lock_net();
    let changes = net.changes();
    (net, changes)
}

impl rhizo_abi::Sockets for CallNet {
    #[inline(always)]
    fn net(&mut self) -> &mut Net {
        &mut self.0.get_or_insert_with(first_use).0
    }

    fn handles(&mut self) -> Option<rhizo_abi::Handles<'_>> {
        let (tree, grants) = lent()?;
        HANDLES.store(true, Ordering::Relaxed);
        let net = self.net();
        // SAFETY: the table is reached only under the sockets' lock, which
        // `self` holds until the call ends, longer than this borrow of it.
        let grants = unsafe { &mut *grants.ptr() };
        Some(rhizo_abi::Handles {
            tree: tree.get(),
            grants,
            net,
        })
    }

    fn output(&mut self, cell: u32, bytes: &[u8]) {
        if !OBSERVED.load(Ordering::Relaxed) {
            return;
        }
        let frame = rhizo_control::Message::Output {
            cell: 0,
            data: bytes.to_vec(),
        }
        .encode(0);
        let net = self.net();
        net.tell(cell, &frame);
        if !net.observed() {
            OBSERVED.store(false, Ordering::Relaxed);
        }
    }

    fn observing(&mut self) {
        HANDLES.store(true, Ordering::Relaxed);
        OBSERVED.store(true, Ordering::Relaxed);
    }

    fn notify(&mut self, notice: rhizo_cell::signals::Notice, from: u32) -> bool {
        signals::notify(notice, from)
    }
}

/// After a call of a cell that reached the sockets (`net`, with the grant
/// table if the call took it), when the sockets say so
/// (`rhizo_net::Net::take_after`): the cell received something from
/// another cell (its sticky bit, design D22), the room of channels it made
/// that ended comes back to it, and the grants whose last socket closed
/// are dropped.
#[cold]
#[inline(never)]
pub(super) fn after_handles(cell: &mut Cell, party: u32, frames: &Meter, state: &mut CallState) {
    let net = &mut state.0;
    if net.take_received() {
        cell.exposed = true;
    }
    let ended = net.take_refunds(party);
    if ended != 0 {
        frames.credit_queue(u64::from(ended) * rhizo_cap::ROOM);
    }
    if net.has_dropped()
        && let Some((_, grants)) = lent()
    {
        // SAFETY: the table is reached only under the sockets' lock, which
        // `state` holds.
        rhizo_abi::drop_handed_back(unsafe { &mut *grants.ptr() }, net);
    } // A request on its kernel endpoint, for the boot CPU (task 4.2).
    if net.has_requests() {
        asked();
    }
}

/// Input waits for memory. No change of a socket announces that there is some:
/// the boot CPU looks as it polls the wire, and wakes for it when idle. When
/// it looks next, 0 if none waits.
static INPUT_LATE: AtomicU64 = AtomicU64::new(0);

/// How long such input is left.
const INPUT_RETRY_NS: u64 = 10_000_000;

/// When input that waits for memory is tried again, if some does.
pub(super) fn input_due() -> Option<u64> {
    Some(INPUT_LATE.load(Ordering::Acquire)).filter(|&due| due != 0)
}

/// Whether input waits for cell `id`.
#[cfg(feature = "ktest")]
pub fn input_waits(id: u32) -> bool {
    NET.with(|net| net.input_for(id))
}

/// Has the next look at the sockets try input that waits for memory again,
/// once it is due.
pub(super) fn input_late(now: u64) {
    if input_due().is_some_and(|due| due <= now) {
        INPUT_LATE.store(0, Ordering::Release);
        WOKEN.store(true, Ordering::Release);
    }
}

/// A cell's standard input, for the messages waiting in endpoints the kernel
/// holds. Without the memory for one they wait, as they do while the cell
/// leaves no room, and are tried again ([`input_late`]).
struct Stdin<'a>(&'a mut Live);

impl rhizo_net::Input for Stdin<'_> {
    fn has_room(&mut self, len: usize) -> bool {
        let live = &mut *self.0;
        live.fs.look(|t| t.input_room()).is_none_or(|room| {
            // Under the scheduler's lock: only the allocator is asked.
            len <= room && {
                let made = change_with(
                    live,
                    memory::set_aside,
                    |_| Adds::Unasked,
                    |l| l.fs.on(|t| t.make_input_room(len)),
                );
                if made.is_err()
                    && INPUT_LATE.swap(now_ns() + INPUT_RETRY_NS, Ordering::AcqRel) == 0
                    && crate::arch::cpu::index() != 0
                {
                    crate::smp::wake(0); // it may be waiting for nothing else
                }
                made.is_ok()
            }
        })
    }
    fn push(&mut self, bytes: &[u8]) -> bool {
        self.0.fs.on(|t| t.push_input(bytes)).is_ok()
    }
}

/// Gives `live`, which a socket change woke while it ran, the input
/// waiting for it in endpoints the kernel holds (task 2.5): from the
/// scheduler's nudge, under its lock, then the sockets'.
#[cold]
#[inline(never)]
pub(super) fn take_input(live: &mut Live) {
    NET.with(|net| {
        if net.input_for(live.cell.id) {
            net.take_input(live.cell.id, &mut Stdin(live));
        }
    });
    wake_crew(live);
}

/// Gives every cell of the scheduler that input waits for that input (task
/// 2.5), before the cells woken by socket changes are woken (a sender's
/// message wakes its cell): under the host's lock, then the sockets', as
/// [`wake_woken`] takes them. A cell running now is nudged instead, and
/// takes its input when it is next filed or taken ([`take_input`]).
#[inline(always)]
pub(super) fn deliver_waiting(s: &mut Shared, net: &mut Net) {
    if net.has_input() {
        deliver_all(s, net);
    }
}

#[cold]
#[inline(never)]
fn deliver_all(s: &mut Shared, net: &mut Net) {
    let ids = net.input_cells().to_vec();
    for id in ids {
        // Not looked for while it runs: that walks every queue and sleeper.
        if running_on(s, id) == 0
            && let Some(live) = s.find_mut(lent_tree(), id)
        {
            net.take_input(id, &mut Stdin(live));
            wake_crew(live);
        }
    }
}

/// What an observer reads last of a cell that ended this way (design D12,
/// item 37: its exit status goes to its observe handles).
fn last_word(ending: Ending) -> Vec<u8> {
    use rhizo_control::State;
    let state = match ending {
        Ending::Exit(code) => State::Exited(code),
        Ending::Fault => State::Fault,
        Ending::Killed | Ending::OutOfCpu | Ending::Suspended | Ending::Signal(_) => State::Killed,
    };
    // Without the signal that ended it: what observers read is unchanged.
    let signal = None;
    rhizo_control::Message::Ended {
        cell: 0,
        state,
        signal,
    }
    .encode(0)
}

/// Makes `fs`, a cell's files, hold `/run/rhizo` with its generation and
/// inbox (design D9 of `add-cell-hierarchy`), before the cell runs.
/// Files every cell shares (an empty tree, the runtimes') get it once, so
/// a new cell copies nothing for it.
pub(super) fn rhizo_files(fs: &mut Fs) {
    if fs.has_rhizo() {
        return;
    }
    // A tree with no room for two entries refuses the cell's own files
    // first: the directory then reads as missing.
    let _ = fs.rhizo_dir();
    let _ = fs.unasked(|t| t.rhizo_put(rhizo_fs::Place::Inbox, rhizo_fs::Kept::Inbox));
}

impl Host {
    /// Changes the tree: under the sockets' lock while other CPUs run
    /// cells, whose system calls read it then. Once a network budget or a
    /// deadline was set, the sockets' buckets and the next deadline follow
    /// (module `budgets`). If cells left a domain for another, its templates
    /// are marked before anything else ends ([`cells_left`](Self::cells_left)).
    pub(super) fn tree_mut<R>(&mut self, f: impl FnOnce(&mut Tree) -> R) -> R {
        self.tree.get_mut().set_room(super::tree::table_room());
        let r = match budgets::any() {
            true => self.tree_followed(f),
            false => self.tree_room(f),
        };
        if let Some(domain) = self.tree.get_mut().take_left() {
            self.cells_left(domain);
        }
        r
    }

    /// [`tree_mut`](Self::tree_mut) once a budget or a deadline was set.
    #[cold]
    #[inline(never)]
    fn tree_followed<R>(&mut self, f: impl FnOnce(&mut Tree) -> R) -> R {
        let tree = self.tree.get_mut();
        with_net(|net| {
            let r = f(tree);
            budgets::follow(net, tree);
            r
        })
    }

    /// [`tree_mut`](Self::tree_mut) for what grows the tree's room and
    /// leaves its contents as they were (a change planned, design D9 of
    /// `park-idle-cells`): the budgets have nothing to follow.
    pub(super) fn tree_room<R>(&mut self, f: impl FnOnce(&mut Tree) -> R) -> R {
        let others = self.others;
        let tree = self.tree.get_mut();
        if others {
            NET.with(|_| f(tree))
        } else {
            f(tree)
        }
    }

    /// Runs `f` on the sockets, the tree and the grant table, under the
    /// sockets' lock, once the grants whose last socket closed are dropped:
    /// a revocation never meets the number of a grant handed back.
    pub(super) fn with_handles<R>(
        &mut self,
        f: impl FnOnce(&mut Net, &Tree, &mut Grants) -> R,
    ) -> R {
        HANDLES.store(true, Ordering::Relaxed);
        let (tree, grants) = (&self.tree, &mut self.grants);
        with_net_noted(|net| {
            // The host's own reference, under the lock every other user of
            // the table takes.
            let g = grants.0.get_mut();
            rhizo_abi::drop_handed_back(g, net);
            f(net, tree.get(), g)
        })
    }

    /// Lends this host's tree and grant table to the system calls of its
    /// cells, before they run.
    pub(super) fn lend(&self) {
        TREE_AT.store(&self.tree as *const TreeCell as usize, Ordering::Release);
        GRANTS_AT.store(
            &self.grants as *const GrantsCell as usize,
            Ordering::Release,
        );
    }

    /// The host goes: what it lent with it.
    pub(super) fn lent_no_more(&self) {
        abandon_volume_request();
        let me = &self.tree as *const TreeCell as usize;
        if TREE_AT
            .compare_exchange(me, 0, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            GRANTS_AT.store(0, Ordering::Release);
        }
    }

    /// Grants cell `holder` a handle on cell `target` with `rights` at
    /// `by`'s request, as its `/run/rhizo/cell/<label>` (design D9: the
    /// host grants any cell to any cell, a cell only a handle on a
    /// descendant to itself or a descendant); returns the grant. Refused
    /// as the grant table refuses it (control never to the cell it names
    /// or a descendant, the exposure check of design D8, the bounds), and
    /// with `NotFound` if `holder` is not live, `Exists` if the label is
    /// taken, `Invalid` if it is no label.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn grant(
        &mut self,
        by: Actor,
        holder: u32,
        target: u32,
        rights: Rights,
        label: &[u8],
    ) -> Result<u32, CapError> {
        let label = Label::new(label)?;
        if label.as_bytes().is_empty() {
            return Err(CapError::Invalid);
        }
        let ask = Ask {
            rights,
            holder,
            label: label.clone(),
            ..Ask::default()
        };
        // A taken label is refused before anything is granted.
        let mut path = b"/run/rhizo/cell/".to_vec();
        path.extend_from_slice(label.as_bytes());
        match self.with_live(holder, |l| {
            l.fs.look(|t| t.rhizo_entry(None, &path)).is_ok()
        }) {
            None => return Err(CapError::NotFound),
            Some(true) => return Err(CapError::Exists),
            Some(false) => {}
        }
        let object = Object::Cell(target);
        let g = self.with_handles(|net, tree, grants| {
            grants.grant(tree, net.channels(), by, object, ask)
        })?;
        let place = rhizo_fs::Place::Cell(label.as_bytes());
        let put = self.change_files(holder, |l| {
            l.fs.on(|t| t.rhizo_put(place, rhizo_fs::Kept::Grant(g)))
        });
        let refused = match put {
            Some(Ok(())) => return Ok(g),
            Some(Err(rhizo_fs::Error::Exists)) => CapError::Exists,
            Some(Err(_)) => CapError::NoMemory,
            None => CapError::NotFound,
        };
        let _ = self.with_handles(|net, tree, grants| {
            grants.revoke(tree, Actor::Host, g, &mut |id, _| net.grant_gone(id))
        });
        Err(refused)
    }

    /// Revokes grant `g` and everything derived from it at `by`'s request
    /// (design D9: the host any grant, a cell those granted in its
    /// subtree): channel endpoints read as reset, cell handles refuse
    /// operations with `EACCES`, and what was opened through them ends;
    /// live views are unmounted, and a view whose owner's grant goes ends
    /// (design D11).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn revoke(&mut self, by: Actor, g: u32) -> Result<(), CapError> {
        let views = self.with_handles(|net, tree, grants| {
            let (mut gone, mut views) = (Vec::new(), Vec::new());
            grants.revoke(tree, by, g, &mut |id, x| match view_gone(x) {
                Some(v) => views.push(v),
                None => gone.push(id),
            })?;
            gone.into_iter().for_each(|id| net.grant_gone(id));
            Ok(views)
        })?;
        if !views.is_empty() {
            self.views_gone(&views);
        }
        Ok(())
    }

    /// Makes a channel between live cells `a` and `b` and grants each one
    /// end with `rights` (an endpoint's) as its `/run/rhizo/chan/<label>`
    /// (design D9 and D14: the host grants a new channel between two
    /// cells); returns the two grants, `a`'s first. The channel is the
    /// host's, its room charged to nobody (design D10). Refused, leaving
    /// nothing behind: `Invalid` if `a` is `b` or `label` is no label,
    /// `NotFound` if either is not live, `Exists` if either has the label
    /// taken, and as the grant table refuses an endpoint (the exposure
    /// check of design D8, the bounds).
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn grant_channel(
        &mut self,
        a: u32,
        b: u32,
        rights: Rights,
        label: &[u8],
    ) -> Result<[u32; 2], CapError> {
        let label = Label::new(label)?;
        if label.as_bytes().is_empty() || a == b {
            return Err(CapError::Invalid);
        }
        let mut path = b"/run/rhizo/chan/".to_vec();
        path.extend_from_slice(label.as_bytes());
        for c in [a, b] {
            match self.with_live(c, |l| l.fs.look(|t| t.rhizo_entry(None, &path)).is_ok()) {
                None => return Err(CapError::NotFound),
                Some(true) => return Err(CapError::Exists),
                Some(false) => {}
            }
        }
        // Both ends granted, each with its socket, or neither.
        let made = self.with_handles(|net, tree, grants| {
            let ch = net
                .channels_mut()
                .create(tree, Actor::Host, &|_| rhizo_cap::Limits::ZERO)?;
            let mut made: Vec<(u32, u32)> = Vec::new();
            for (end, holder) in rhizo_cap::Channels::endpoints(ch).into_iter().zip([a, b]) {
                let ask = Ask {
                    rights,
                    holder,
                    label: label.clone(),
                    ..Ask::default()
                };
                let object = Object::Endpoint(end);
                let one = grants
                    .grant(tree, net.channels(), Actor::Host, object, ask)
                    .and_then(|g| match net.endpoint(end, g, rights) {
                        Ok(s) => Ok((g, s)),
                        Err(_) => {
                            let _ = grants.revoke(tree, Actor::Host, g, &mut |_, _| {});
                            Err(CapError::NoMemory)
                        }
                    });
                match one {
                    Ok(m) => made.push(m),
                    Err(e) => {
                        undo_ends(net, tree, grants, &made);
                        net.drop_channel(ch);
                        return Err(e);
                    }
                }
            }
            Ok([made[0], made[1]])
        })?;
        let place = rhizo_fs::Place::Chan(label.as_bytes());
        for (k, (&(_, s), holder)) in made.iter().zip([a, b]).enumerate() {
            let put = self.change_files(holder, |l| {
                l.fs.on(|t| t.rhizo_put(place, rhizo_fs::Kept::Socket(s)))
            });
            if put == Some(Ok(())) {
                continue;
            }
            // Take back the entries made, then let go of both ends.
            for &c in &[a, b][..k] {
                let _ = self.change_files(c, |l| l.fs.on(|t| t.rhizo_take(place)));
            }
            self.with_handles(|net, tree, grants| undo_ends(net, tree, grants, &made));
            return Err(match put {
                Some(Err(rhizo_fs::Error::Exists)) => CapError::Exists,
                None => CapError::NotFound,
                _ => CapError::NoMemory,
            });
        }
        Ok([made[0].0, made[1].0])
    }

    /// Every grant of the table, with its number (for the host's `grants`
    /// request).
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn grant_list(&mut self) -> Vec<(u32, rhizo_cap::Grant)> {
        if !HANDLES.load(Ordering::Relaxed) {
            return Vec::new();
        }
        self.with_handles(|_, _, grants| grants.iter().map(|(g, x)| (g, x.clone())).collect())
    }

    /// Every grant from the one numbered `from` on.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn grants_from(&mut self, from: u32, mut each: impl FnMut(u32, &rhizo_cap::Grant)) {
        if HANDLES.load(Ordering::Relaxed) {
            self.with_handles(|_, _, grants| {
                let from = grants.iter().skip_while(|(g, _)| *g < from);
                from.for_each(|(g, x)| each(g, x));
            });
        }
    }

    /// Whether `by` controls cell `id` (design D2): the host, an ancestor,
    /// or a cell holding a handle with the control right on it.
    pub(super) fn controls(&self, by: Actor, id: u32) -> bool {
        self.tree.get().controls(by, id) || self.holds_control(by, id)
    }

    /// Whether cell `by` holds a handle with the control right on cell `id`.
    fn holds_control(&self, by: Actor, id: u32) -> bool {
        let Actor::Cell(a) = by else {
            return false;
        };
        self.grants
            .read(|g| g.holds(a, Object::Cell(id), Rights::CONTROL))
    }

    /// The authority under which an operation `by` asks for on cell `id`
    /// runs in the tree (design D2): `by`'s own when it is the host or an
    /// ancestor; for the holder of a control handle on `id`, that of
    /// `id`'s parent, never the host's (a root's handle holder gets
    /// `Denied` for what only the host may do); `Denied` otherwise.
    pub(super) fn acting(&self, by: Actor, id: u32) -> Result<Actor, CapError> {
        let tree = self.tree.get();
        let parent = tree.get(id).ok_or(CapError::NotFound)?.parent();
        if tree.controls(by, id) {
            return Ok(by);
        }
        match parent {
            rhizo_cap::HOST => Err(CapError::Denied),
            p if self.holds_control(by, id) => Ok(Actor::Cell(p)),
            _ => Err(CapError::Denied),
        }
    }

    /// Whether the handles still hold after the tree became `tree` around
    /// the cells `cells` (design D8, D2): no control handle on a cell held
    /// by it or a descendant, every exposure within its ceiling. Free while
    /// nobody holds a handle: the tree alone keeps every child within its
    /// parent's policy.
    pub(super) fn handles_admit(&self, tree: &Tree, cells: &[u32]) -> bool {
        if !HANDLES.load(Ordering::Relaxed) {
            return true;
        }
        self.grants
            .read(|g| g.iter().next().is_none() || g.admits(tree, cells).is_ok())
    }

    /// Cells `roots` were promoted at their parent's end: their subtrees'
    /// handle ends follow them, and a subtree whose handles would now break
    /// an exposure ceiling (design D8), or whose check passes the bound of
    /// work the promotions share in one hold of the lock (D10 of
    /// `park-idle-cells`), has its root put in `refused`, which has room
    /// for all of `roots` (`Ended::refused`). A root with no handle end in
    /// its subtree costs nothing. They are checked in the order of `roots`:
    /// the first take the work.
    pub(super) fn handles_admit_promoted(&mut self, roots: &[u32], refused: &mut Vec<u32>) {
        if roots.is_empty() || !HANDLES.load(Ordering::Relaxed) {
            return;
        }
        self.with_handles(|_, tree, g| {
            // Nothing to allocate: a promoted cell stays under ancestors
            // it already had (one with a CPU cap or an exclusive set, in
            // its domain) or none, and every ancestor that counts its
            // handle ends already has its entry.
            for &r in roots {
                g.moved(tree, r);
            }
            if g.iter().next().is_none() {
                return;
            }
            g.begin_hold();
            for &r in roots {
                if g.admits_promoted(tree, r).is_err() {
                    debug_assert!(refused.len() < refused.capacity(), "room for every root");
                    refused.push(r);
                }
            }
            g.end_hold();
        });
    }

    /// Makes room in the grant table to follow a move of a cell
    /// ([`handles_moved`](Self::handles_moved)), before it is made.
    pub(super) fn handles_room_to_move(&mut self) -> Result<(), CapError> {
        if !HANDLES.load(Ordering::Relaxed) {
            return Ok(());
        }
        self.with_handles(|_, _, g| g.room_to_move())
    }

    /// Cell `top` moved under another parent: its subtree's handle ends
    /// follow it (design D10 of `park-idle-cells`), in the room
    /// [`handles_room_to_move`](Self::handles_room_to_move) made.
    pub(super) fn handles_moved(&mut self, top: u32) {
        if HANDLES.load(Ordering::Relaxed) {
            self.with_handles(|_, tree, g| g.moved(tree, top));
        }
    }

    /// [`handles_admit`](Self::handles_admit) for the tree as `change`
    /// would leave it, checked through the change rather than on a copy
    /// of the tree (design D9 of `park-idle-cells`): `Denied`, or
    /// `NoMemory` if the check could not be made.
    pub(super) fn handles_admit_change(&self, change: &Change) -> Result<(), CapError> {
        if !HANDLES.load(Ordering::Relaxed) {
            return Ok(());
        }
        let tree = self.tree.get();
        self.grants.read(|g| match g.iter().next() {
            None => Ok(()),
            Some(_) => g.admits_change(tree, change),
        })
    }

    /// Cell `id` left (ended as `ending`, or was suspended): its observers
    /// read `ending`'s last word then end of file and its input senders'
    /// writes fail. Ended, the handles on it are revoked, those it held
    /// dropped, and its inbox closes with the channels waiting there.
    /// Suspended, it keeps all of these under its identifier for its
    /// resume (format version 12, design D13 of `add-cell-hierarchy`):
    /// its endpoints stay parked, taking messages, and its inbox takes
    /// channels. Nothing to do while no cell ever had a handle.
    #[inline(always)]
    pub(super) fn cell_left(&mut self, id: u32, ending: Ending) {
        if HANDLES.load(Ordering::Relaxed) {
            self.handles_left(id, ending);
        }
    }

    /// [`cell_left`](Self::cell_left) once cells have handles.
    #[inline(never)]
    fn handles_left(&mut self, id: u32, ending: Ending) {
        if self.approvals.is_some() {
            self.approvals_left(id);
        }
        if ending == Ending::Suspended {
            self.with_handles(|net, _, _| {
                net.cell_suspended(id);
                OBSERVED.store(net.observed(), Ordering::Relaxed);
            });
            return;
        }
        let last = last_word(ending);
        let views = self.with_handles(|net, _, grants| {
            // Its observers' last word first, before their handles go.
            net.cell_ended(id, &last);
            // The handles on it are revoked; of those it held, cell and
            // accelerator handles are dropped (what was opened through
            // them stays until closed: its copies' forked sessions),
            // channel endpoints read as closed, and the views it owned end
            // (design D11).
            let (mut gone, mut views) = (Vec::new(), Vec::new());
            grants.cell_gone(id, &mut |g, x| match view_gone(x) {
                Some(v) => views.push(v),
                None => {
                    let dropped = x.holder() == id
                        && matches!(x.object(), Object::Cell(_) | Object::Accel(_));
                    gone.push((g, dropped));
                }
            });
            for (g, dropped) in gone {
                match dropped {
                    true => net.forget_grant(g),
                    false => net.grant_gone(g),
                }
            }
            OBSERVED.store(net.observed(), Ordering::Relaxed);
            views
        });
        if !views.is_empty() {
            self.views_gone(&views);
        }
    }
}

/// Lets go of the channel ends `made` (grant, socket) granted by
/// [`Host::grant_channel`] before it was refused: each grant revoked, so
/// its socket reads as closed, and the socket released.
pub(super) fn undo_ends(net: &mut Net, tree: &Tree, grants: &mut Grants, made: &[(u32, u32)]) {
    for &(g, s) in made {
        let _ = grants.revoke(tree, Actor::Host, g, &mut |id, _| net.grant_gone(id));
        net.release(s);
    }
}
