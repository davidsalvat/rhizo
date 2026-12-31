//! How the host's cells share the CPUs (design D23 of `add-cell-hierarchy`):
//! round robin while every cell is a root of the default weight without a
//! cap, where round robin gives each domain exactly its weight's part;
//! otherwise by weight, domains then the cells of each, within caps. The
//! scheduler computes the shares when the tree changes, never when a cell
//! runs, and only those that change (design D9 of `tree-in-parts`): it is
//! told the cells that did. Some changes still have it learn the whole tree.
//! The CPUs of a root's exclusive set (design D17) run its domain alone, the
//! others the rest.

use super::*;
use rhizo_cap::limits::WEIGHT_DEFAULT;
use rhizo_cap::{Error as TreeError, HOST, Node, Tree};
use rhizo_sched::fair::{self, DEPTH, Forest, PERIOD_NS, Room, Told, with_room};
use rhizo_sched::{Sets, Share as _};

/// How long nothing must have needed weights before cells share round robin
/// again, and how many times what the scheduler took to learn the tree, if
/// that is longer: what needs weights now and then has it learnt once.
const EVEN_NS: u64 = 10_000_000_000;
const EVEN_TIMES: u64 = 1_000;

/// How many cells may enter before the queues' room is looked at again.
const AHEAD: usize = 64;

/// The longest wait before shares left for lack of memory are computed.
const RETRY_NS: u64 = 1_000_000_000;

/// Whether node `n` takes from round robin what its weight gives it: a
/// root (alone in its domain) of the default weight, without a cap.
fn even(n: &Node) -> bool {
    n.root_cap() == Some(u32::MAX) && n.weight() == WEIGHT_DEFAULT
}

/// Whether node `n` leaves the scheduler as round robin over every CPU:
/// [`even`], and without an exclusive CPU set.
fn plain(n: &Node) -> bool {
    even(n) && n.cpus() == 0
}

/// Whether every node of `tree` is plain, or is once cell `id` is a root
/// with its weight.
pub(super) fn plain_as_root(tree: &Tree, id: u32) -> bool {
    let alone = |n: &Node| n.children() == 0 && tree.standing(n).cpu_max == u32::MAX;
    tree.iter().all(|n| match n.id() == id {
        true => alone(n) && n.weight() == WEIGHT_DEFAULT,
        false => plain(n),
    })
}

/// Whether a root placed with `spec` is plain (see [`plain`]).
pub(super) fn plain_root(spec: &rhizo_cap::Spec) -> bool {
    spec.weight == WEIGHT_DEFAULT && spec.cpu_max == u32::MAX && spec.cpus == 0
}

/// Whether root `id` may get the exclusive CPU set `set` (design D17): see
/// [`Sets::fits`], beside every other root's set.
pub(super) fn set_fits(tree: &rhizo_cap::Tree, id: u32, set: u64) -> bool {
    let others = tree.iter().filter(|n| n.is_root() && n.id() != id);
    let taken = others.fold(0, |t, n| t | n.cpus());
    Sets::fits(crate::smp::count(), taken, set)
}

/// A CPU cap in thousandths of a CPU, in nanoseconds of CPU time per
/// period (`u32::MAX`: none).
fn cap_ns(cpu_max: u32) -> Option<u64> {
    (cpu_max != u32::MAX).then(|| u64::from(cpu_max) * PERIOD_NS / 1000)
}

/// The kernel's tree as the scheduler reads it.
struct Cells<'a>(&'a Tree);

impl Cells<'_> {
    fn of(&self, n: &Node) -> fair::Node {
        let at = self.0.standing(n);
        fair::Node {
            key: n.id(),
            parent: (!n.is_root()).then(|| n.parent()),
            domain: at.domain,
            weight: n.weight().into(),
            cap_ns: cap_ns(at.cpu_max),
        }
    }

    /// Every node, by identifier.
    fn all(&self) -> impl Iterator<Item = fair::Node> + Clone {
        self.0.iter().map(|n| self.of(n))
    }
}

impl Forest for Cells<'_> {
    fn node(&self, key: u32) -> Option<fair::Node> {
        self.0.get(key).map(|n| self.of(n))
    }

    fn after(&self, top: u32, at: u32) -> Option<u32> {
        self.0.after(top, at)
    }
}

/// A change of the tree about to be made, as far as the shares go.
#[derive(Debug, Clone, Copy)]
pub(super) struct Joins {
    /// The cells that enter the tree.
    pub enter: usize,
    /// Where cells come to be.
    pub to: To,
    /// Nodes with a CPU cap among those that enter or are placed again.
    pub capped: usize,
    /// The cell that moves with all below it ([`HOST`]: none).
    pub top: u32,
    /// Whether they are all [`plain`]: the change alone keeps round robin.
    pub plain: bool,
    /// Whether one of them gets an exclusive CPU set.
    pub set: bool,
    /// Bytes set aside for the cell that asks: they may serve what the
    /// change only borrows.
    pub own: u64,
    /// A cell with a memory limit asks: what the change takes past `own` is
    /// refused before anything kept loaded gives way.
    pub within: bool,
}

/// Where a change of the tree puts cells.
#[derive(Debug, Clone, Copy)]
pub(super) enum To {
    /// So many in this domain.
    Domain(u32, usize),
    /// In so many new domains, so many in each.
    New(usize, usize),
}

impl Joins {
    /// Nothing enters and nothing moves.
    const NONE: Self = Self {
        enter: 0,
        to: To::New(0, 0),
        capped: 0,
        top: HOST,
        plain: true,
        set: false,
        own: 0,
        within: false,
    };

    /// One cell enters as a plain root.
    pub const ROOT: Self = Self {
        enter: 1,
        to: To::New(1, 1),
        ..Self::NONE
    };
}

/// The memory [`Host::reshare`] works in, beside the room it finds in the
/// scheduler's tables.
#[derive(Debug)]
pub(super) struct Ready {
    /// Whether the scheduler learns the whole tree.
    whole: bool,
    /// The lists of capped nodes of cells it does not know yet.
    lists: Vec<Vec<u32>>,
    sets: Vec<(u32, u64)>,
    /// The weights, if cells do not share by them yet.
    fair: Option<Fair>,
    /// When this began.
    since: u64,
}

/// Takes the room `walk` asks for, which the kernel keeps: first measured,
/// and refused if cells may not take that much. For a cell with memory left
/// of its limit (`own`), the kernel's reserve gives it ([`hold_past_limit`]):
/// that limit is not used up by tables that serve every cell. What is kept
/// loaded gives way only after that, only if it `may_drop`, and never for a
/// cell that asks `within` its limit.
fn take_room(
    (own, within): (u64, bool),
    may_drop: bool,
    mut walk: impl FnMut(&mut Room),
) -> Result<(), TreeError> {
    let mut room = Room::default();
    walk(&mut room);
    let bytes = room.bytes as u64;
    if bytes == 0 {
        return Ok(());
    }
    memory::beside(|| {
        let aside = (own > 0).then(|| hold_past_limit(bytes)).flatten();
        let fits = aside.is_some()
            || match may_drop && !within {
                true => cells_may_take(bytes),
                false => memory::cell_may_hold(bytes, 0),
            };
        room.take = fits;
        if fits {
            walk(&mut room);
        }
        match room.short || !fits {
            true => Err(TreeError::NoMemory),
            false => Ok(()),
        }
    })
}

/// Cells share evenly from now on: those a cap holds run.
fn unweighed(s: &mut Shared) {
    if let Some(f) = s.sched.shares() {
        f.uncap();
        s.sched.unhold();
    }
    s.sched.set_shares(None);
}

/// The scheduler places a cell however deep the tree lets it be.
const _: () = assert!(DEPTH == rhizo_cap::limits::DEPTH_MAX as usize);

/// Room in the table of sets for `more` cells.
#[cold]
#[inline(never)]
fn sets_room(shared: &mut Global<Shared>, room: &mut Room, more: usize) {
    shared.with(|s| {
        if let Some(sets) = s.sched.sets_mut() {
            sets.room(room, more);
        }
    });
}

impl Host {
    /// Takes the memory that `joins` will need of the scheduler, before the
    /// tree changes: room in the queues for the cells that enter, and, if
    /// cells share by weight or will, what [`reshare`](Self::reshare) needs.
    /// `NoMemory`, changing nothing, without it: the change is refused.
    ///
    /// The change and [`reshare`](Self::reshare) must follow at once: taking
    /// a cell in between may settle another's end, which shares the CPUs
    /// again and may use this room for the cells it promotes.
    #[inline(always)]
    pub(super) fn ready(
        &mut self,
        enter: usize,
        plain: bool,
        joins: impl FnOnce(&mut Self) -> Joins,
    ) -> Result<Option<Box<Ready>>, TreeError> {
        if self.enters(enter, plain) {
            return Ok(None);
        }
        let joins = joins(self);
        self.ready_for(joins)
    }

    /// Whether `n` cells enter with nothing to get ready: a `plain` change
    /// on round robin, with room in the queues, which they take.
    #[inline(always)]
    pub(super) fn enters(&mut self, n: usize, plain: bool) -> bool {
        let left = self.room_left.checked_sub(n);
        let enters = !self.by_weight && plain && left.is_some();
        if enters {
            self.room_left = left.unwrap_or(0);
        }
        enters
    }

    /// [`ready`](Self::ready) past its one test.
    #[cold]
    #[inline(never)]
    pub(super) fn ready_for(&mut self, joins: Joins) -> Result<Option<Box<Ready>>, TreeError> {
        match self.room_left.checked_sub(joins.enter) {
            Some(left) => self.room_left = left,
            None => self.queue_room(joins.enter, (joins.own, joins.within))?,
        }
        if !self.by_weight && joins.plain {
            return Ok(None);
        }
        self.ready_shares(joins).map(Some)
    }

    /// Room for `more` live cells in every CPU's queue and among the
    /// sleepers, so that queueing one never needs memory, and for [`AHEAD`]
    /// others while there is memory for them.
    #[cold]
    #[inline(never)]
    fn queue_room(&mut self, more: usize, own: (u64, bool)) -> Result<(), TreeError> {
        let (n, room) = self.locked(|s| {
            let live = s.live();
            (live + more, s.sched.room_for())
        });
        if room < n + AHEAD && self.grow_queues(n + AHEAD, (0, false), false).is_err() && room < n {
            self.grow_queues(n, own, true)?;
        }
        // Cells only end meanwhile: at least this many more may enter.
        self.room_left = self.locked(|s| s.sched.room_for()) - n;
        Ok(())
    }

    /// Room for `n` live cells in the queues, which grow one at a time, the
    /// lock let go in between.
    fn grow_queues(&mut self, n: usize, own: (u64, bool), may_drop: bool) -> Result<(), TreeError> {
        take_room(own, may_drop, |room| {
            let mut table = 0;
            while self.locked(|s| s.sched.room(room, table, n)) {
                table += 1;
            }
        })
    }

    /// Whether the scheduler was not told of an earlier change: it learns
    /// the whole tree after the next, however small.
    pub(super) fn is_behind(&self) -> bool {
        self.late.is_some() || self.walks.unshared
    }

    /// Whether the top of `joins` had an exclusive CPU set, and how many cells
    /// come with it to a domain that has one.
    #[cold]
    #[inline(never)]
    fn enclosed(&self, joins: &Joins) -> (bool, usize) {
        let had = self
            .tree
            .get()
            .get(joins.top)
            .is_some_and(|n| n.cpus() != 0);
        match joins.to {
            To::Domain(d, n) if self.set_of(d).is_some() => (had, n),
            _ => (had, 0),
        }
    }

    /// The exclusive CPU set of domain `domain`.
    fn set_of(&self, domain: u32) -> Option<u64> {
        let set = self.sets.iter().find(|s| s.0 == domain);
        set.map(|s| s.2)
    }

    /// Runs `f` on the tree and the scheduler, then wakes an idle CPU for
    /// what it let run.
    fn tell(&mut self, f: impl FnOnce(&Tree, &mut Shared)) {
        let tree = self.tree.get();
        if !self.others {
            return f(tree, self.shared.get_mut());
        }
        self.shared.with(|s| f(tree, s));
        self.admit(|_| {});
    }

    #[cold]
    #[inline(never)]
    fn ready_shares(&mut self, joins: Joins) -> Result<Box<Ready>, TreeError> {
        let since = now_ns();
        let tree = self.tree.get();
        // Whether it had a set, and those that come to a domain with one.
        let (had, enclosed) = match self.sets.is_empty() {
            true => (false, 0),
            false => self.enclosed(&joins),
        };
        let begins = !self.shares && !joins.plain;
        let whole = joins.set || had || begins || self.is_behind();
        let weighs = whole || self.shares;
        let (mut caps, mut sets) = (joins.capped, 0);
        if whole {
            let n = tree.len() + joins.enter;
            let mut set = joins.set;
            for n in tree.iter() {
                caps += usize::from(tree.standing(n).cpu_max != u32::MAX);
                set |= n.cpus() != 0;
            }
            sets = if set { n } else { 0 };
        }
        // Given back at the end of the change.
        let past = ((sets * size_of::<(u32, u64)>()) as u64).saturating_sub(joins.own);
        let taken = memory::beside(|| {
            let _aside = match past > 0 && joins.within {
                true => hold_past_limit(past)?,
                false => Aside::NONE,
            };
            let fits = past == 0 || joins.within || cells_may_take(past);
            fits.then(|| with_room(sets)).flatten()
        });
        let sets = taken.ok_or(TreeError::NoMemory)?;
        // A cell resumed enters under a new key before its old one goes.
        let more = match joins.to {
            To::Domain(_, n) => joins.enter.max(n),
            To::New(..) => joins.enter,
        };
        // Shared beside the tree: other CPUs run cells meanwhile.
        let (shared, others) = (&mut self.shared, self.others);
        let (mut fair, mut lists) = (None, Vec::new());
        take_room((joins.own, joins.within), true, |room| {
            if enclosed > 0 && !whole {
                sets_room(shared, room, enclosed);
            }
            let mut take = |f: &mut Fair| {
                let (caps, new) = match whole {
                    true => {
                        let new = tree.iter().filter(|n| !f.knows(n.id())).count();
                        (caps, new + joins.enter)
                    }
                    false => (f.caps() + caps, joins.enter),
                };
                // The cells keep their lists of capped nodes.
                let above = caps.min(DEPTH);
                let new = if above > 0 { new } else { 0 };
                room.vec(&mut lists, new);
                room.bytes += (new - lists.len()) * above * size_of::<u32>();
                while room.take && !room.short && lists.len() < new {
                    match with_room(above) {
                        Some(list) => lists.push(list),
                        None => room.short = true,
                    }
                }
                let (to, joined) = match joins.to {
                    To::Domain(d, n) => (d, n),
                    To::New(..) => (HOST, 0),
                };
                let new = match joins.to {
                    To::New(domains, each) => (domains, each),
                    To::Domain(..) => (0, 0),
                };
                let of = |(d, n)| (d, if d == to { n + joined } else { n });
                if whole {
                    let cells = f.len().max(tree.len()) + more;
                    f.room(room, (cells, caps), tree.domains().map(of), new);
                    f.room_below(room, tree.iter().map(Node::id), above);
                } else {
                    let cells = f.len() + more;
                    let to = (to != HOST).then(|| of((to, tree.members(to))));
                    f.room(room, (cells, caps), to.into_iter(), new);
                    let cells = Cells(tree);
                    f.room_below(room, cells.below(joins.top).map(|n| n.key), above);
                }
            };
            let known = |s: &mut Shared, take: &mut dyn FnMut(&mut Fair)| {
                s.sched.shares().as_mut().map(take).is_some()
            };
            let known = match others {
                true => shared.with(|s| known(s, &mut take)),
                false => known(shared.get_mut(), &mut take),
            };
            if !known && weighs {
                take(fair.get_or_insert_with(|| Fair::new(crate::smp::count())));
            }
        })?;
        Ok(Box::new(Ready {
            whole,
            lists,
            sets,
            fair,
            since,
        }))
    }

    /// Cell `id` left the tree with [`Ended::gone`](rhizo_cap::Ended::gone),
    /// and what it kept went elsewhere, as `ended` says; nothing can refuse
    /// that. `parent` was its own, `root` its domain's and `lender` whom its
    /// weight was from. The scheduler is told, if cells share by weight;
    /// without memory for the new domains of those kept, they keep their
    /// parts of the one they left and the caps above them there until
    /// [`reshare_late`](Self::reshare_late) finds some.
    /// [`reshare_ended`](Self::reshare_ended) follows.
    #[cold]
    #[inline(never)]
    pub(super) fn end_told(
        &mut self,
        (id, parent): (u32, u32),
        (root, lender): (u32, u32),
        ended: &rhizo_cap::Ended,
    ) {
        if !self.sets.is_empty() {
            self.left_sets(id, &ended.gone);
        }
        if !self.shares || self.is_behind() {
            return;
        }
        let tree = self.tree.get();
        let (shared, others) = (&mut self.shared, self.others);
        let (kept, cells) = (&ended.promoted, &Cells(tree));
        let taken = kept.is_empty() || {
            let caps = kept.iter().flat_map(|&p| cells.below(p));
            let caps = caps.filter(|n| n.cap_ns.is_some()).count();
            let to = kept.iter().filter_map(|&p| tree.domain(p));
            let to = to.map(|d| (d, tree.members(d)));
            // Tried again later: nothing kept loaded is dropped for it.
            take_room((0, true), false, |room| {
                let mut take = |s: &mut Shared| {
                    if let Some(f) = s.sched.shares() {
                        let caps = f.caps() + caps;
                        f.room(room, (f.len(), caps), to.clone(), (0, 0));
                        for &p in kept {
                            f.room_below(room, cells.below(p).map(|n| n.key), caps);
                        }
                    }
                };
                match others {
                    true => shared.with(take),
                    false => take(shared.get_mut()),
                }
            })
            .is_ok()
        };
        if !taken {
            self.late = Some((now_ns(), PERIOD_NS / 2));
            return;
        }
        // What a walk ends goes with all below its top: the shares of those
        // left there meanwhile are nobody's to wait for.
        let ending = self.walks.killing;
        let ends = ending != HOST && (parent == ending || tree.is_ancestor(ending, parent));
        let left = (!ends).then_some(Told::Left(parent));
        let told = (kept.iter().map(|&p| Told::Placed(p)).chain(left))
            .chain([root, lender].map(Told::Weighs));
        let now = now_ns();
        self.tell(|tree, s| {
            if let Some(f) = s.sched.shares() {
                f.unlink(id);
                f.tell(&Cells(tree), told, &mut Vec::new(), now);
                for &gone in ended.gone.iter().chain([&id]) {
                    f.gone(gone);
                }
            }
            s.sched.unhold();
        });
        self.shared_as_told();
    }

    /// A walk promoted `tops` from below a cell that ended: they are nobody's
    /// children until each is told with those below it
    /// ([`tell_promoted`](Self::tell_promoted)), and stand still until then.
    /// `weighed`: whose weight the ones that become roots have a part of.
    pub(super) fn unlink_promoted(&mut self, tops: &[u32], weighed: [u32; 2]) {
        if tops.is_empty() {
            return;
        }
        if !self.shares || self.is_behind() {
            self.walks.unshared = true;
            return;
        }
        let now = now_ns();
        self.tell(|tree, s| {
            if let Some(f) = s.sched.shares() {
                tops.iter().for_each(|&top| f.unlink(top));
                let told = weighed.into_iter().map(Told::Weighs);
                f.tell(&Cells(tree), told, &mut Vec::new(), now);
            }
            s.sched.unhold();
        });
    }

    /// Promoted `top`, with those below it to follow, gets the share and the
    /// domain of its place, and that domain room for them. Without memory
    /// for that the scheduler learns the whole tree at the walk's end.
    pub(super) fn tell_promoted(&mut self, top: u32) {
        if !self.shares || self.is_behind() {
            return;
        }
        let tree = self.tree.get();
        let to = tree.domain(top).map(|d| (d, tree.members(d)));
        let shared = &self.shared;
        // Nothing kept loaded is dropped for it.
        let taken = take_room((0, true), false, |room| {
            shared.with(|s| {
                if let Some(f) = s.sched.shares() {
                    f.room(room, (f.len(), f.caps() + 1), to.into_iter(), (0, 0));
                }
            });
        });
        match taken {
            Ok(()) => self.tell_moved(top),
            Err(_) => self.walks.unshared = true,
        }
    }

    /// Cell `id`, which a walk moved, gets what its new place gives it.
    pub(super) fn tell_moved(&mut self, id: u32) {
        if !self.shares || self.is_behind() {
            return;
        }
        let now = now_ns();
        let set = self.tree.get().domain(id).and_then(|d| self.set_of(d));
        self.tell(|tree, s| {
            if let Some(sets) = s.sched.sets_mut() {
                // In one it was in before, if any: no memory.
                sets.give([id].into_iter(), set);
            }
            if let Some(f) = s.sched.shares() {
                f.moved(&Cells(tree), id, now);
            }
            s.sched.unhold();
        });
    }

    /// The last of those that one end kept is where it belongs, `top`: if
    /// that is below a cell, the others there get their shares beside it.
    pub(super) fn tell_beside(&mut self, top: u32) {
        if !self.shares || self.is_behind() {
            return;
        }
        let to = self.tree.get().get(top).map_or(HOST, |n| n.parent());
        if to != HOST {
            let (told, now) = ([Told::Left(to)].into_iter(), now_ns());
            self.tell(|tree, s| {
                if let Some(f) = s.sched.shares() {
                    f.tell(&Cells(tree), told, &mut Vec::new(), now);
                }
                s.sched.unhold();
            });
        }
        self.shared_as_told();
    }

    /// After cells left the tree: the scheduler learns all of it if it was
    /// not told of them ([`end_told`](Self::end_told)). In a part of a walk
    /// that waits for the walk's end.
    #[inline(always)]
    pub(super) fn reshare_ended(&mut self) {
        if self.shares && self.is_behind() {
            match self.walks.in_part {
                true => self.walks.unshared = true,
                false => self.reshare_without(),
            }
        }
    }

    /// The scheduler learns the whole tree. Without memory for that, the
    /// cells that ended go from it, which takes none, and it is tried again
    /// later.
    #[cold]
    #[inline(never)]
    pub(super) fn reshare_without(&mut self) {
        // Tried again later: nothing kept loaded is dropped for it.
        let joins = Joins {
            within: true,
            ..Joins::NONE
        };
        let none = core::iter::empty::<Told>();
        self.late.get_or_insert((0, PERIOD_NS / 2));
        match self.ready_shares(joins) {
            Ok(ready) => self.reshare(Some(ready), none),
            Err(_) => {
                self.tell(|tree, s| {
                    if let Some(f) = s.sched.shares() {
                        f.keep(Cells(tree).all(), |id| tree.get(id).is_some());
                        s.sched.unhold();
                    }
                });
                let wait = self.late.map_or(PERIOD_NS, |(_, w)| (2 * w).min(RETRY_NS));
                self.late = Some((now_ns().saturating_add(wait), wait));
            }
        }
    }

    /// Computes the shares an end left as they were for lack of memory.
    /// Every other end tries too, but cells also free memory the host does
    /// not see: the boot CPU looks as it runs, and wakes for it when idle,
    /// less and less often down to once per [`RETRY_NS`].
    #[inline(always)]
    pub(super) fn reshare_late(&mut self) {
        if self.late.is_some() || self.even_at.is_some() {
            self.reshare_due();
        }
    }

    #[cold]
    #[inline(never)]
    fn reshare_due(&mut self) {
        if self.even_at.is_some_and(|at| at <= now_ns()) {
            debug_assert!(self.tree.get().iter().all(even), "nothing needs weights");
            if !self.sets.is_empty() {
                (self.shares, self.late, self.even_at) = (false, None, None);
                return self.admit(unweighed);
            }
            return self.share_evenly();
        }
        if self.late.is_some_and(|(at, _)| at <= now_ns()) {
            self.reshare_without();
        }
    }

    /// Round robin over every CPU: takes no memory.
    fn share_evenly(&mut self) {
        (self.by_weight, self.shares) = (false, false);
        self.sets.clear();
        (self.late, self.even_at) = (None, None);
        self.admit(|s| {
            if s.sched.sets().is_some() {
                s.sched.set_sets(None);
            }
            unweighed(s);
        });
    }

    /// Suspended cell `old` is now `new`, or back: so it is for the
    /// scheduler, with its cap and what that owes (design D3 of
    /// `owe-cap-overrun`). [`reshare`](Self::reshare) follows.
    pub(super) fn rekey_shares(&mut self, old: u32, new: u32) {
        for s in self.sets.iter_mut().filter(|s| s.1 == old) {
            s.1 = new;
        }
        if self.by_weight {
            self.tell(|tree, s| {
                if let Some(sets) = s.sched.sets_mut() {
                    sets.rekey(old, new);
                }
                if let Some(f) = s.sched.shares() {
                    f.rekey(&Cells(tree), old, new);
                }
            });
        }
    }

    /// The cells an end kept get their parts of what the capped cells above
    /// them that ended owe ([`rhizo_cap::Ended::owed`]).
    #[cold]
    #[inline(never)]
    pub(super) fn hand_down(&mut self, owed: &[(u32, u32, u32)]) {
        let (tree, now) = (self.tree.get(), now_ns());
        let parts = owed.iter().filter_map(|&(from, to, parts)| {
            Some((
                from,
                to,
                parts,
                cap_ns(tree.standing(tree.get(to)?).cpu_max)?,
            ))
        });
        let hand = |s: &mut Shared| {
            if let Some(f) = s.sched.shares() {
                f.hand_down(parts, now);
            }
        };
        match self.others {
            true => self.shared.with(hand),
            false => hand(self.shared.get_mut()),
        }
    }

    /// Whether cells share by weight now, not round robin.
    #[cfg(feature = "ktest")]
    pub fn shares_by_weight(&self) -> bool {
        self.by_weight
    }

    /// Tells the scheduler what changed in the tree, `told`, in the memory
    /// [`ready`](Self::ready) took (`None`: round robin holds): round robin
    /// over every CPU while every node is plain; otherwise the exclusive
    /// sets, and, unless every node is [`even`], each cell's domain, share
    /// and capped ancestors, each domain's weight and each cap. Time used so
    /// far stays counted.
    #[inline(always)]
    pub(super) fn reshare(
        &mut self,
        ready: Option<Box<Ready>>,
        told: impl Iterator<Item = Told> + Clone,
    ) {
        match ready {
            None => {}
            Some(ready) if ready.whole => self.reshare_all(ready),
            Some(ready) => self.reshare_told(ready, told),
        }
    }

    #[cold]
    #[inline(never)]
    fn reshare_told(&mut self, ready: Box<Ready>, told: impl Iterator<Item = Told> + Clone) {
        let (now, mut lists) = (now_ns(), ready.lists);
        if !self.sets.is_empty() {
            self.tell_sets(told.clone());
        }
        if !self.shares {
            #[cfg(feature = "ktest")]
            self.check_shares();
            return;
        }
        self.tell(|tree, s| {
            if let Some(f) = s.sched.shares() {
                f.tell(&Cells(tree), told, &mut lists, now);
            }
            s.sched.unhold();
        });
        self.shared_as_told();
    }

    /// The cells `told` says came or moved are in the sets of their domains
    /// from now on, in the memory [`ready`](Self::ready) took.
    #[cold]
    #[inline(never)]
    fn tell_sets(&mut self, told: impl Iterator<Item = Told> + Clone) {
        let tree = self.tree.get();
        // One that is new waits nowhere yet.
        let moved = told.clone().any(|t| !matches!(t, Told::Placed(_)));
        let come = told.filter_map(|t| match t {
            Told::Placed(top) => Some((top, tree.domain(top).and_then(|d| self.set_of(d)))),
            _ => None,
        });
        self.shared.with(|s| {
            let Some(sets) = s.sched.sets_mut() else {
                return;
            };
            for (top, set) in come {
                sets.give(Cells(tree).below(top).map(|n| n.key), set);
            }
            if moved {
                s.sched.refit();
            }
        });
        if moved {
            self.admit(|_| {});
        }
    }

    /// Cell `id` and those `gone` with it are in no exclusive CPU set any
    /// more. The set of a root that ended goes with it, whoever is left of
    /// its domain.
    #[cold]
    #[inline(never)]
    fn left_sets(&mut self, id: u32, gone: &[u32]) {
        let tree = self.tree.get();
        let mut freed = None;
        self.sets.retain(|&(_, root, set)| {
            let kept = tree.get(root).is_some();
            if !kept {
                freed = Some(set);
            }
            kept
        });
        let left = !self.sets.is_empty();
        self.shared.with(|s| {
            let Some(sets) = s.sched.sets_mut() else {
                return;
            };
            sets.give(gone.iter().copied().chain([id]), None);
            if let Some(set) = freed {
                sets.free(set);
                match left {
                    true => s.sched.refit(),
                    false => s.sched.set_sets(None),
                }
            }
        });
        if freed.is_some() {
            self.by_weight = left || self.shares;
            self.admit(|_| {});
        }
    }

    /// The scheduler was told: round robin after a while, if it goes on
    /// giving every cell the same.
    fn shared_as_told(&mut self) {
        let even = self.locked(|s| s.sched.shares().as_ref().is_some_and(Fair::is_even));
        self.even_after(even);
        #[cfg(feature = "ktest")]
        self.check_shares();
    }

    /// Whether round robin would give each cell the same after a change. It
    /// comes back only once it did for a while ([`EVEN_NS`]), whatever cells
    /// ended meanwhile.
    fn even_after(&mut self, even: bool) {
        let wait = EVEN_NS.max(EVEN_TIMES.saturating_mul(self.learnt_in));
        self.even_at = match even {
            true => self.even_at.or(Some(now_ns().saturating_add(wait))),
            false => None,
        };
    }

    #[cold]
    #[inline(never)]
    fn reshare_all(&mut self, ready: Box<Ready>) {
        #[cfg(feature = "ktest")]
        {
            self.learnt_whole += 1;
        }
        let new = ready.fair.is_some();
        if new && self.tree.get().iter().all(plain) {
            return self.share_evenly();
        }
        let Ready {
            mut lists,
            sets,
            mut fair,
            since,
            ..
        } = *ready;
        let tree = self.tree.get();
        let domain = |n: &Node| tree.standing(n).domain;
        let roots = tree.iter().filter(|n| n.is_root() && n.cpus() != 0);
        self.sets = roots.map(|n| (domain(n), n.id(), n.cpus())).collect();
        let sets = self.sets(sets);
        (self.by_weight, self.late) = (true, None);
        self.locked(|s| {
            if sets.is_some() || s.sched.sets().is_some() {
                s.sched.set_sets(sets);
            }
        });
        let even = self.tree.get().iter().all(even);
        self.shares = !(even && new);
        if !self.shares {
            #[cfg(feature = "ktest")]
            self.check_shares();
            return; // only the sets
        }
        let now = now_ns();
        let mut learn = |tree: &Tree, f: &mut Fair| {
            let is_there = |id| tree.get(id).is_some();
            f.tell_all(Cells(tree).all(), is_there, &mut lists, now);
        };
        if let Some(fair) = &mut fair {
            learn(self.tree.get(), fair);
        }
        self.tell(|tree, s| {
            match s.sched.shares() {
                Some(f) => learn(tree, f),
                None => s.sched.set_shares(fair),
            }
            s.sched.unhold();
        });
        if new {
            self.learnt_in = now_ns() - since;
            #[cfg(feature = "ktest")]
            {
                self.learnt += 1;
            }
        }
        self.even_after(even);
        #[cfg(feature = "ktest")]
        self.check_shares();
    }

    /// Whether the scheduler has what the whole tree gives each cell, in a
    /// small one and while no walk is open, which tells some of it later.
    #[cfg(feature = "ktest")]
    pub(super) fn check_shares(&mut self) {
        let tree = self.tree.get();
        if tree.len() <= 100 && !tree.is_walked() {
            let anew = self.sets(Vec::new());
            let same = self.shared.with(|s| s.sched.sets() == anew.as_ref());
            assert!(same, "the set of a cell");
            let told = self.shared.with(|s| {
                let f = s.sched.shares().as_ref();
                f.map_or(Ok(()), |f| f.check(&Cells(tree).all()))
            });
            assert_eq!(told, Ok(()), "the share of a cell");
        }
    }

    /// The exclusive CPU sets of the tree's cells (design D17): each cell
    /// of a domain whose root has one, with it; `None` when no root has
    /// one. The host gives only sets that fit ([`set_fits`]). `keys` has
    /// the room.
    fn sets(&self, mut keys: Vec<(u32, u64)>) -> Option<Sets> {
        if self.sets.is_empty() {
            return None;
        }
        let tree = self.tree.get();
        let set = |n: &Node| Some((n.id(), self.set_of(tree.standing(n).domain)?));
        keys.extend(tree.iter().filter_map(set));
        Sets::new(crate::smp::count(), keys)
    }

    /// The CPU time live cell `id` has used, counted while it has a CPU
    /// time quota (in-kernel tests and benchmarks).
    #[cfg(any(feature = "ktest", feature = "bench-cell"))]
    pub fn cpu_ns(&mut self, id: u32) -> Option<u64> {
        self.with_live(id, |live| live.cell.cpu_ns)
    }

    /// The CPU time the scheduler charged the domain of cell `id`, exactly,
    /// while cells share by weight: what it weighs domains by (in-kernel
    /// tests).
    #[cfg(feature = "ktest")]
    pub fn charged_ns(&mut self, id: u32) -> Option<u64> {
        let domain = self.domain(id)?;
        self.locked(|s| s.sched.shares().as_ref()?.domain_charged_ns(domain))
    }

    /// Whether a used-up CPU cap holds live cell `id` (in-kernel tests).
    #[cfg(feature = "ktest")]
    pub fn cap_holds(&mut self, id: u32) -> bool {
        self.locked(|s| s.sched.held(id))
    }

    /// How often cells came to share by weight, the scheduler learning the
    /// tree for it, and how long the last time took (in-kernel tests).
    #[cfg(feature = "ktest")]
    pub fn shares_learnt(&self) -> (u32, u64) {
        (self.learnt, self.learnt_in)
    }

    /// How often the scheduler learnt the whole tree, for any reason.
    #[cfg(feature = "ktest")]
    pub fn learnt_whole(&self) -> u32 {
        self.learnt_whole
    }

    /// Brings the return to round robin `ns` nearer, as if that time had
    /// gone by, and looks whether it is due (in-kernel tests).
    #[cfg(feature = "ktest")]
    pub fn even_sooner(&mut self, ns: u64) {
        self.even_at = self.even_at.map(|at| at.saturating_sub(ns));
        self.reshare_late();
    }

    /// Whether an end left the shares for later (in-kernel tests).
    #[cfg(feature = "ktest")]
    pub fn shares_late(&self) -> bool {
        self.late.is_some()
    }

    /// The longest slice charged since cells share by weight (in-kernel
    /// tests).
    #[cfg(feature = "ktest")]
    pub fn longest_slice_ns(&mut self) -> Option<u64> {
        self.locked(|s| Some(s.sched.shares().as_ref()?.longest_slice_ns()))
    }

    /// The same as the domains count it: two ticks at most.
    #[cfg(feature = "ktest")]
    pub fn counted_slice_ns(&mut self) -> Option<u64> {
        self.locked(|s| Some(s.sched.shares().as_ref()?.counted_slice_ns()))
    }

    /// Adds `n` plain roots to the tree that are no cells, for a test of
    /// what a change of the tree needs with that many; `n` 0 removes them.
    #[cfg(feature = "ktest")]
    pub fn crowd(&mut self, n: u32) {
        const FIRST: u32 = 1 << 30;
        let tree = self.tree.get_mut();
        tree.set_room(rhizo_cap::limits::CELLS_MAX);
        let there: Vec<u32> = tree.iter().map(Node::id).filter(|&i| i >= FIRST).collect();
        for id in there {
            tree.end(id, 0, &mut || id).expect("a root");
        }
        for id in FIRST..FIRST + n {
            tree.add_root(id, rhizo_cap::Spec::default(), 0)
                .expect("room for a root");
        }
        if self.by_weight {
            self.reshare_without();
        }
    }
}
