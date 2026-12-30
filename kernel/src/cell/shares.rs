//! How the host's cells share the CPUs (design D23 of `add-cell-hierarchy`):
//! round robin while every cell is a root of the default weight without a
//! cap, where round robin gives each domain exactly its weight's part;
//! otherwise by weight, domains then the cells of each, within caps. The
//! scheduler's shares are computed from the tree when it changes, never
//! when a cell runs. So are the exclusive CPU sets (design D17): the CPUs
//! each domain with one runs on alone, the others running on the rest.

use super::*;
use rhizo_cap::limits::WEIGHT_DEFAULT;
use rhizo_cap::{Error as TreeError, Node, Tree};
use rhizo_sched::fair::{self, DEPTH, Flat, PERIOD_NS, Room, with_room};
use rhizo_sched::{Sets, Share as _};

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

/// What the scheduler keeps of one node: its identifier, domain, weight if
/// it is its domain's root, flattened share, capped nodes and cap.
type Shares = (u32, u32, Option<u32>, u64, Vec<u32>, Option<u64>);

/// A change of the tree about to be made, as far as the shares go.
#[derive(Debug, Clone, Copy)]
pub(super) struct Joins {
    /// The cells that enter the tree.
    pub enter: usize,
    /// Where cells come to be.
    pub to: To,
    /// Nodes with a CPU cap among those that enter or are placed again.
    pub capped: usize,
    /// Whether they are all [`plain`]: the change alone keeps round robin.
    pub plain: bool,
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
        plain: true,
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
    flat: Flat,
    shares: Vec<Shares>,
    lists: Vec<Vec<u32>>,
    sets: Vec<(u32, u64)>,
    /// The weights, if cells do not share by them yet.
    fair: Option<Fair>,
}

/// Whether cells of `joins` join domain `d`.
fn is_joined(joins: Joins, d: u32) -> bool {
    matches!(joins.to, To::Domain(to, _) if to == d)
}

/// The cells `room` is for in each domain of `tree`, `joins` made.
fn members(
    tree: &rhizo_cap::Tree,
    joins: Joins,
) -> (impl Iterator<Item = (u32, usize)> + Clone, (usize, usize)) {
    let (to, more, new) = match joins.to {
        To::Domain(d, n) => (d, n, (0, 0)),
        To::New(domains, each) => (0, 0, (domains, each)),
    };
    let of = move |(d, n)| (d, if d == to { n + more } else { n });
    (tree.domains().map(of), new)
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

    #[cold]
    #[inline(never)]
    fn ready_shares(&mut self, joins: Joins) -> Result<Box<Ready>, TreeError> {
        let tree = self.tree.get();
        let n = tree.len() + joins.enter;
        let (mut caps, mut sets) = (joins.capped, !joins.plain);
        for n in tree.iter() {
            caps += usize::from(tree.standing(n).cpu_max != u32::MAX);
            sets |= n.cpus() != 0;
        }
        let above = caps.min(DEPTH);
        let (sets, lists) = (if sets { n } else { 0 }, if caps > 0 { n } else { 0 });
        let each = Flat::NODE + size_of::<Shares>();
        let bytes = n * each + sets * size_of::<(u32, u64)>() + lists * size_of::<Vec<u32>>();
        // Given back at the end of the change.
        let past = (bytes as u64).saturating_sub(joins.own);
        let taken = || {
            Some(Ready {
                flat: Flat::with_room(n)?,
                shares: with_room(n)?,
                lists: with_room(lists)?,
                sets: with_room(sets)?,
                fair: None,
            })
        };
        let ready = memory::beside(|| {
            let _aside = match past > 0 && joins.within {
                true => hold_past_limit(past)?,
                false => Aside::NONE,
            };
            let fits = past == 0 || joins.within || cells_may_take(past);
            fits.then(taken).flatten()
        });
        let mut ready = ready.ok_or(TreeError::NoMemory)?;
        let (domains, new) = members(tree, joins);
        // The scheduler has room for the domains it knows, but for the one
        // cells join; an end may have made others.
        let every = self.late.is_some() || joins.enter == 0 && joins.plain;
        // A cell resumed enters under a new key before its old one goes.
        let more = match joins.to {
            To::Domain(_, n) => joins.enter.max(n),
            To::New(..) => joins.enter,
        };
        // Shared beside the tree: other CPUs run cells meanwhile.
        let (shared, others) = (&mut self.shared, self.others);
        let mut fair = None;
        take_room((joins.own, joins.within), true, |room| {
            // The cells keep their lists of capped nodes.
            room.bytes += lists * above * size_of::<u32>();
            while room.take && !room.short && ready.lists.len() < lists {
                match with_room(above) {
                    Some(list) => ready.lists.push(list),
                    None => room.short = true,
                }
            }
            let mut take = |f: &mut Fair| {
                let cells = f.len().max(tree.len()) + more;
                let every = every || f.len() == 0;
                let to = |&(d, _): &(u32, usize)| every || is_joined(joins, d);
                f.room(room, (cells, caps), domains.clone().filter(to), new);
            };
            let known = |s: &mut Shared, take: &mut dyn FnMut(&mut Fair)| {
                s.sched.shares().as_mut().map(take).is_some()
            };
            let known = match others {
                true => shared.with(|s| known(s, &mut take)),
                false => known(shared.get_mut(), &mut take),
            };
            if !known {
                take(fair.get_or_insert_with(|| Fair::new(crate::smp::count())));
            }
        })?;
        ready.fair = fair;
        Ok(Box::new(ready))
    }

    /// Cells left the tree, which nothing can refuse: the shares again if
    /// cells share by weight. Without memory for that, the cells that
    /// ended go from them, which takes none, and the others keep theirs, a
    /// promoted cell its part of the domain it left and the caps above it
    /// there, until [`reshare_late`](Self::reshare_late) finds some. In a
    /// part of a walk it waits for the walk's end.
    #[inline(always)]
    pub(super) fn reshare_ended(&mut self) {
        match self.by_weight {
            true if self.walks.in_part => self.walks.unshared = true,
            true => self.reshare_without(),
            false => {}
        }
    }

    #[cold]
    #[inline(never)]
    fn reshare_without(&mut self) {
        if self.tree.get().iter().all(plain) {
            return self.share_evenly();
        }
        // Tried again later: nothing kept loaded is dropped for it.
        let joins = Joins {
            within: true,
            ..Joins::NONE
        };
        match self.ready_shares(joins) {
            Ok(ready) => self.reshare(Some(ready)),
            Err(_) => {
                let tree = self.tree.get();
                let forget = |s: &mut Shared| {
                    if let Some(f) = s.sched.shares() {
                        f.retain(|id| tree.get(id).is_some());
                        s.sched.unhold();
                    }
                };
                match self.others {
                    true => self.shared.with(forget),
                    false => forget(self.shared.get_mut()),
                }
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
        if self.late.is_some() {
            self.reshare_due();
        }
    }

    #[cold]
    #[inline(never)]
    fn reshare_due(&mut self) {
        if self.late.is_some_and(|(at, _)| at <= now_ns()) {
            self.reshare_without();
        }
    }

    /// Round robin over every CPU: takes no memory.
    fn share_evenly(&mut self) {
        (self.by_weight, self.late) = (false, None);
        self.admit(|s| {
            if s.sched.sets().is_some() {
                s.sched.set_sets(None);
            }
            unweighed(s);
        });
    }

    /// Suspended cell `old` is now `new`, or back: so is its cap, with what
    /// it owes (design D3 of `owe-cap-overrun`). [`reshare`](Self::reshare)
    /// follows.
    pub(super) fn rekey_cap(&mut self, old: u32, new: u32) {
        if self.by_weight {
            self.locked(|s| {
                if let Some(f) = s.sched.shares() {
                    f.rekey_cap(old, new);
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

    /// Computes from the tree, which changed, how cells share the CPUs, in
    /// the memory [`ready`](Self::ready) took (`None`: round robin holds):
    /// round robin over every CPU while every node is plain; otherwise the
    /// exclusive sets, and, unless every node is [`even`], each cell's
    /// domain, flattened share and capped ancestors, each domain's weight
    /// and each cap. Time used so far stays counted.
    #[inline(always)]
    pub(super) fn reshare(&mut self, ready: Option<Box<Ready>>) {
        if let Some(ready) = ready {
            self.reshare_in(ready);
        }
    }

    #[cold]
    #[inline(never)]
    fn reshare_in(&mut self, ready: Box<Ready>) {
        if self.tree.get().iter().all(plain) {
            return self.share_evenly();
        }
        let Ready {
            mut flat,
            mut shares,
            mut lists,
            sets,
            fair,
        } = *ready;
        (self.by_weight, self.late) = (true, None);
        let sets = self.sets(sets);
        self.locked(|s| {
            if sets.is_some() || s.sched.sets().is_some() {
                s.sched.set_sets(sets);
            }
        });
        let tree = self.tree.get();
        let nodes = || tree.iter();
        if nodes().all(even) {
            self.admit(unweighed);
            return;
        }
        flat.fill(nodes().map(|n| fair::Node {
            key: n.id(),
            parent: (!n.is_root()).then(|| n.parent()),
            weight: n.weight().into(),
            cap_ns: cap_ns(tree.standing(n).cpu_max),
        }));
        let mut caps = false;
        shares.extend(nodes().enumerate().map(|(i, n)| {
            let mut capped = lists.pop().unwrap_or_default();
            let share = flat.place(i, &mut capped);
            let root = n.is_root().then(|| n.weight().into());
            let at = tree.standing(n);
            let cap = cap_ns(at.cpu_max);
            caps |= cap.is_some();
            (n.id(), at.domain, root, share, capped, cap)
        }));
        let now = now_ns();
        self.admit(|s| {
            if s.sched.shares().is_none() {
                s.sched.set_shares(fair);
            }
            let Some(f) = s.sched.shares() else {
                return;
            };
            for (id, domain, root, share, capped, _) in &mut shares {
                if let Some(weight) = *root {
                    f.set_domain(*domain, weight);
                }
                f.set_cell(*id, *domain, *share, core::mem::take(capped));
            }
            // After the cells: those that left a stop note the end it had.
            if caps || f.has_caps() {
                for (id, .., cap) in shares {
                    f.set_cap(id, cap, now);
                }
            }
            // Last, so that the domains made ready for new cells stay.
            f.retain(|id| flat.at(id).is_some());
            s.sched.unhold();
        });
    }

    /// The exclusive CPU sets of the tree's cells (design D17): each cell
    /// of a domain whose root has one, with it; `None` when no root has
    /// one. The host gives only sets that fit ([`set_fits`]). `keys` has
    /// the room.
    fn sets(&self, mut keys: Vec<(u32, u64)>) -> Option<Sets> {
        let tree = self.tree.get();
        let domain = |n: &Node| tree.standing(n).domain;
        let roots = tree.iter().filter(|n| n.is_root() && n.cpus() != 0);
        let mut sets: Vec<(u32, u64)> = roots.map(|n| (domain(n), n.cpus())).collect();
        if sets.is_empty() {
            return None;
        }
        sets.sort_unstable();
        let set = |n: &Node| {
            let at = sets.binary_search_by_key(&domain(n), |s| s.0).ok()?;
            Some((n.id(), sets[at].1))
        };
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
    }
}
