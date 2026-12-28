//! Kills of a subtree, and what a cell that ended takes with it or
//! promotes, in parts (change `tree-in-parts`, design D2, D3, D5 and D6):
//! the host's loop asks for a part once a turn ([`Host::go_on_walks`]) and
//! runs cells in between.
#![cfg_attr(
    not(feature = "ktest"),
    allow(
        dead_code,
        reason = "the control kernel opens walks with task 3.5 of `tree-in-parts`"
    )
)]

use super::tree::{fresh_domain, tell_kept, tell_unkept};
use super::*;
use alloc::collections::{BTreeMap, VecDeque};
use rhizo_cap::walk::{Act, Kind, Walk};
use rhizo_cap::{Actor, Error as TreeError, HOST, Kept, OnParentEnd};

/// Most cells one part ends, and most a subtree killed at once has; few in
/// the in-kernel tests, so that small kills have several parts.
pub const PART_CELLS: usize = 512;
/// Longest a part goes on to another cell.
#[cfg(not(feature = "ktest"))]
const WALK_NS: u64 = 5_000_000;
/// The same, which in-kernel tests set, not to depend on the host's speed.
#[cfg(feature = "ktest")]
pub static WALK_NS: AtomicU64 = AtomicU64::new(5_000_000);
/// Nodes counted between two looks at the clock.
const COUNTED: usize = 64;

/// The open walks, and what waits for them.
#[derive(Debug)]
pub(super) struct Walks {
    open: Vec<Open>,
    /// Whose turn it is to start the next part.
    turn: usize,
    /// When the next part may run: cells had as long as the last one took.
    due: u64,
    /// The cells that ended under a walk, whose nodes it has not removed:
    /// the CPU time each used and the frames still set aside for it, which
    /// its parent gets back then.
    dead: BTreeMap<u32, (u64, u64)>,
    /// Ends asked again once a walk ends or has counted: of cells above an
    /// open one, or below a cell whose end counts.
    waiting: Vec<End>,
    /// Whether the end of a cell above more than a part's nodes opens a
    /// walk ([`Host::end_by_parts`]).
    pub(super) ends: bool,
    /// The ends whose walks still count: their tops are not dead yet.
    counting: Vec<End>,
    /// The cells ends promoted, in the order their walks go: one walk goes
    /// over one after another.
    promoted: VecDeque<Promoted>,
    /// The promoted top whose cells end, not admitted ([`HOST`]: none).
    ending: u32,
    /// A part runs: what is computed from the whole tree, how cells share
    /// the CPUs and the network budgets, follows once at its end.
    pub(super) in_part: bool,
}

/// A cell promoted at its parent's end, the top of a walk of its own.
#[derive(Debug, Clone, Copy)]
struct Promoted {
    top: u32,
    /// The cell that ended, in whose table its cells stop.
    from: u32,
    /// Its handles passed the exposure check.
    admitted: bool,
}

#[derive(Debug)]
struct Open {
    walk: Walk,
    /// The live cells left to end, at most; those counted so far while it
    /// counts.
    left: usize,
    stage: Stage,
    unkept: Unkept,
}

/// Whom a walk over a cell that ended does not promote, though their policy
/// says so.
#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "few are open, and a box could find no memory"
)]
enum Unkept {
    /// Nobody, or not known yet: what the count noted.
    Noted(Kept),
    /// These, in the walk's order, the last first, and why.
    Unfit(Vec<(u32, &'static str)>),
    /// Any, for lack of memory.
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Sealed: its cells run while it counts them.
    Counting,
    /// Its cells run until it reaches them, there being no memory for their
    /// table; tried again after this many ends.
    Unmarked(usize),
    /// Its cells stop.
    Marked,
    /// Over a promoted top, its cells stopped: gives each its place in the
    /// tree and its own copies of what it shared, or ends it.
    Moving,
    /// The same top, unmarked: its cells run again.
    Returning,
    /// The same top, not admitted, all its cells ended: removes them.
    Removing,
}

/// Whether the part that began at `start` goes on to no other cell.
fn late(start: u64) -> bool {
    #[cfg(not(feature = "ktest"))]
    let most = WALK_NS;
    #[cfg(feature = "ktest")]
    let most = WALK_NS.load(Ordering::Relaxed);
    now_ns() - start >= most
}

pub static PROBE: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

impl Walks {
    pub(super) const fn new() -> Self {
        Self {
            open: Vec::new(),
            turn: 0,
            due: 0,
            dead: BTreeMap::new(),
            waiting: Vec::new(),
            ends: false,
            counting: Vec::new(),
            promoted: VecDeque::new(),
            ending: HOST,
            in_part: false,
        }
    }

    /// Cell `end` ended under a walk: its node stays until the walk comes,
    /// and all its limit set aside, which its parent gets back only then.
    pub(super) fn died(&mut self, end: &End) {
        self.dead.insert(end.id, (end.cpu_ns, end.aside));
    }

    /// `end` is asked again once a walk below its cell ended.
    pub(super) fn wait_above(&mut self, end: End) {
        self.waiting.push(end);
    }

    /// The frames set aside for cell `id`, which ended and whose node waits
    /// for a walk over it or below it: they go with the node.
    pub(super) fn aside_of(&mut self, id: u32) -> Option<&mut u64> {
        let above = self.waiting.iter_mut().find(|e| e.id == id);
        above
            .map(|e| &mut e.aside)
            .or_else(|| self.dead.get_mut(&id).map(|d| &mut d.1))
    }

    /// The host goes: every end not applied to the tree.
    pub(super) fn drain(&mut self) -> impl Iterator<Item = End> {
        self.open.clear();
        self.promoted.clear();
        let dead = core::mem::take(&mut self.dead).into_iter();
        let dead = dead.map(|(id, (cpu_ns, aside))| End { id, cpu_ns, aside });
        dead.chain(core::mem::take(&mut self.waiting))
            .chain(core::mem::take(&mut self.counting))
    }
}

impl Host {
    /// Ends cell `id` and its subtree at `by`'s request, as
    /// [`kill_tree`](Self::kill_tree), but by parts: `true` if it was small
    /// enough to be done at once, else [`go_on_walks`](Self::go_on_walks)
    /// does it, and nothing is made in the subtree from now on. `Closing`
    /// if a walk is open at, above or below `id` (until task 3.4 of
    /// `tree-in-parts`).
    pub fn begin_kill(&mut self, id: u32, by: Actor) -> Result<bool, TreeError> {
        if !self.controls(by, id) {
            return Err(self.refusal(id));
        }
        if self.tree.get().closing_top(id).is_some() || self.walked_below(id) {
            return Err(TreeError::Closing);
        }
        let Some(walk) = self.large(id) else {
            return self.kill_tree(id, by).map(|()| true);
        };
        (self.walks.open.try_reserve(1)).map_err(|_| TreeError::NoMemory)?;
        self.open(walk)?;
        Ok(false)
    }

    /// From now on what ends with a cell that ended does so by parts, if it
    /// is more than one part: whoever asks for it calls
    /// [`go_on_walks`](Self::go_on_walks) (for good with task 3.5 of
    /// `tree-in-parts`).
    pub fn end_by_parts(&mut self) {
        self.walks.ends = true;
    }

    /// Whether `end` waits for a walk: its cell's own, opened here if the
    /// cell is above more than a part's nodes, under no walk and above
    /// none, or one above it that still counts, or that goes over a top
    /// just promoted. Without memory for the walk's record it is applied
    /// whole.
    #[cold]
    #[inline(never)]
    pub(super) fn ends_later(&mut self, end: &End) -> bool {
        let End { id, cpu_ns, aside } = *end;
        let end = End { id, cpu_ns, aside };
        if let Some(top) = self.tree.get().closing_top(id) {
            // Were its node dead, it could go with a promoted cell, whose
            // walk ends nothing.
            let waits = self.walks.counting.iter().any(|e| e.id == top)
                || top != self.walks.ending && self.tree.get().promoted_from(top).is_some();
            if waits {
                self.walks.waiting.push(end);
            }
            return waits;
        }
        if self.walked_below(id) {
            return false;
        }
        let Some(walk) = self.large(id) else {
            return false;
        };
        let room =
            self.walks.open.try_reserve(1).is_ok() && self.walks.counting.try_reserve(1).is_ok();
        if !room || self.open(walk).is_err() {
            return false;
        }
        self.walks.counting.push(end);
        true
    }

    /// Whether a walk is open below cell `id`.
    fn walked_below(&self, id: u32) -> bool {
        let tree = self.tree.get();
        let open = self.walks.open.iter().map(|w| w.walk.top());
        let mut tops = open.chain(self.walks.promoted.iter().map(|p| p.top));
        tops.any(|top| tree.is_ancestor(id, top))
    }

    /// The walk that counts cell `id`'s subtree, not acting on what it
    /// passes, if that has more nodes than a part ends.
    fn large(&self, id: u32) -> Option<Walk> {
        let tree = self.tree.get();
        let walk = Walk::new(tree, id, Kind::Suspend)?;
        let mut peek = walk.clone();
        let large = (0..=PART_CELLS).all(|_| peek.next(tree).is_some());
        large.then_some(walk)
    }

    /// Seals the top of `walk`, for whose record there is room, and opens
    /// it.
    fn open(&mut self, walk: Walk) -> Result<(), TreeError> {
        self.tree_mut(|t| t.seal(walk.top()))?;
        self.walks.open.push(Open {
            walk,
            left: 0,
            stage: Stage::Counting,
            unkept: Unkept::Noted(Kept::new()),
        });
        Ok(())
    }

    /// Runs one part of the open walks, unless cells have not had as long
    /// as the last one took: once a turn of the host's loop. A walk that
    /// ends before the part does leaves the rest to the next one (design
    /// D5). Returns when to call it again, `None` with no walk open.
    pub fn go_on_walks(&mut self) -> Option<u64> {
        if self.walks.open.is_empty() {
            return None;
        }
        let start = now_ns();
        if start < self.walks.due {
            return Some(self.walks.due);
        }
        self.walks.in_part = true;
        let mut ended = 0;
        while !self.walks.open.is_empty() {
            let at = self.walks.turn % self.walks.open.len();
            // What is asked meanwhile finds its top there.
            let there = &mut self.walks.open[at];
            let same = Open {
                walk: there.walk.clone(),
                left: there.left,
                stage: there.stage,
                unkept: Unkept::All,
            };
            let mut open = core::mem::replace(there, same);
            if !self.walk_on(&mut open, start, &mut ended) {
                self.walks.open[at] = open;
                self.walks.turn = at + 1;
                break;
            }
            self.walks.open.remove(at);
            self.walks.turn = at;
            self.free_stopped(open.walk.top());
            self.ask_again();
        }
        self.walks.in_part = false;
        let t2 = now_ns();
        if budgets::any() {
            self.budgets_changed();
        }
        self.reshare_ended();
        let now = now_ns();
        PROBE[7].fetch_max(now - t2, Ordering::Relaxed);
        self.walks.due = now + (now - start);
        (!self.walks.open.is_empty()).then_some(self.walks.due)
    }

    /// Goes on with walk `open` in the part that began at `start` and
    /// `ended` that many cells: `true` once the walk is done.
    fn walk_on(&mut self, open: &mut Open, start: u64, ended: &mut usize) -> bool {
        match open.stage {
            Stage::Moving | Stage::Returning | Stage::Removing => {
                return self.go_over_promoted(open, start, ended);
            }
            Stage::Counting => {
                if !self.count_more(open, start) {
                    return false;
                }
                let top = open.walk.top();
                open.walk = Walk::new(self.tree.get(), top, Kind::Kill).expect("sealed: it stays");
                match self.walks.counting.iter().position(|e| e.id == top) {
                    None => open.stage = self.stage(top, open.left),
                    Some(at) => {
                        let end = self.walks.counting.swap_remove(at);
                        self.ends.push(end);
                        self.settle(); // its node is dead
                        open.stage = self.stage(top, open.left);
                        self.promote_from(top, open);
                        self.ask_again();
                        if late(start) {
                            return false;
                        }
                    }
                }
            }
            Stage::Unmarked(_) | Stage::Marked => {}
        }
        while let Some(act) = open.walk.next(self.tree.get()) {
            match act {
                Act::End(id) => {
                    self.end_under_walk(id);
                    open.left = open.left.saturating_sub(1);
                    continue; // its node is next
                }
                Act::Remove(id) | Act::Suspend(id) | Act::Settle(id) => {
                    self.tell_if_unkept(open, id);
                    self.remove_dead(id);
                }
            }
            *ended += 1;
            match &mut open.stage {
                // In one turn, however long, until its cells stop.
                Stage::Unmarked(left) if *left > 1 => *left -= 1,
                Stage::Unmarked(_) => open.stage = self.stage(open.walk.top(), open.left),
                _ if *ended >= PART_CELLS || late(start) => return false,
                _ => {}
            }
        }
        true
    }

    /// Counts on, and notes whom an end would promote: `true` once every
    /// node was seen.
    fn count_more(&mut self, open: &mut Open, start: u64) -> bool {
        let (tree, top) = (self.tree.get(), open.walk.top());
        let ends = self.walks.counting.iter().any(|e| e.id == top);
        for n in 1.. {
            let Some(act) = open.walk.next(tree) else {
                break;
            };
            open.left += usize::from(matches!(act, Act::Suspend(_)));
            let (Act::Suspend(id) | Act::Settle(id) | Act::End(id) | Act::Remove(id)) = act;
            if ends
                && let Unkept::Noted(kept) = &mut open.unkept
                && kept.pass(tree, top, id).is_err()
            {
                open.unkept = Unkept::All;
            }
            if n % COUNTED == 0 && late(start) {
                return false;
            }
        }
        true
    }

    /// Promotes what the end of `top`, dead and marked, keeps, in one step
    /// (design D2 of `tree-in-parts`): their cells stop in `top`'s table
    /// until the walk over them comes. Without memory for all of it, and
    /// for the table, it keeps none, and they end with the rest.
    fn promote_from(&mut self, top: u32, open: &mut Open) {
        let Unkept::Noted(kept) = &mut open.unkept else {
            return;
        };
        if kept.is_empty() {
            return;
        }
        let room = open.stage == Stage::Marked
            && self.walks.promoted.try_reserve(kept.most()).is_ok()
            && self.walks.open.try_reserve(1).is_ok();
        if !room {
            open.unkept = Unkept::All;
            return;
        }
        let t0 = now_ns();
        self.promoted_out(top, |_| 1);
        let now = super::budgets::clock();
        let ended = self.tree_mut(|t| t.promote_below(top, now, &mut fresh_domain, kept));
        PROBE[1].store(now_ns() - t0, Ordering::Relaxed);
        let promoted = ended.as_ref().map_or(0, |e| e.promoted.len());
        self.promoted_out(top, |_| promoted);
        let Ok(mut ended) = ended else {
            open.unkept = Unkept::All;
            return;
        };
        if self.by_weight && !ended.owed.is_empty() {
            self.hand_down(&ended.owed);
        }
        let t1 = now_ns();
        self.handles_admit_promoted(&ended.promoted, &mut ended.refused);
        PROBE[2].store(now_ns() - t1, Ordering::Relaxed);
        PROBE[4].store(ended.promoted.len() as u64, Ordering::Relaxed);
        PROBE[5].store(ended.refused.len() as u64, Ordering::Relaxed);
        PROBE[6].store(ended.unfit.len() as u64, Ordering::Relaxed);
        ended.refused.sort_unstable();
        for &p in &ended.promoted {
            let admitted = ended.refused.binary_search(&p).is_err();
            if !admitted {
                tell_unkept(p, "its handles do not pass the exposure check");
            }
            self.walks.promoted.push_back(Promoted {
                top: p,
                from: top,
                admitted,
            });
        }
        PROBE[3].store(now_ns() - t0, Ordering::Relaxed);
        ended.unfit.reverse();
        open.unkept = Unkept::Unfit(ended.unfit);
        let moves =
            |w: &Open| matches!(w.stage, Stage::Moving | Stage::Returning | Stage::Removing);
        if !self.walks.open.iter().any(moves)
            && let Some(first) = self.walks.promoted.front()
        {
            self.walks.open.push(Open {
                walk: Walk::new(self.tree.get(), first.top, Kind::Suspend).expect("promoted"),
                left: 0,
                stage: Stage::Moving,
                unkept: Unkept::All,
            });
        }
    }

    /// Probe: `each` cells of `groups` groups of 1,015 kept.
    pub fn probe(
        &mut self,
        what: &str,
        groups: u32,
        each: u32,
        capped: bool,
        net: bool,
        held: bool,
        others: u32,
    ) {
        use rhizo_cap::{Limits, NetBudget, OnParentEnd, Rights, Spec};
        let cap = if capped { 8000 } else { u32::MAX };
        let s = |memory: u64, cells, p, weight| Spec {
            limits: Limits {
                memory,
                cpu_ns: u64::MAX,
                sockets: 0,
                cells,
            },
            on_parent_end: if p {
                OnParentEnd::Promote
            } else {
                OnParentEnd::Cascade
            },
            weight,
            cpu_max: cap,
            ..Spec::default()
        };
        self.walks.ends = true;
        let mut ids = || fresh_domain();
        let (root, top) = (ids(), ids());
        let mut kept = Vec::new();
        let size = (64_500 - others * 1000) / 1016;
        self.tree_mut(|t| {
            let none = |_: u32| Limits::ZERO;
            if capped {
                t.add_root(root, s(1 << 45, 1 << 20, false, 10_000), 0)
                    .unwrap();
                t.add_child(
                    top,
                    root,
                    s(1 << 44, 1 << 19, false, 10_000),
                    Actor::Host,
                    &none,
                )
                .unwrap();
            } else {
                t.add_root(top, s(1 << 44, 1 << 19, false, 10_000), 0)
                    .unwrap();
            }
            for g in 0..size {
                let mid = ids();
                t.add_child(
                    mid,
                    top,
                    s(1 << 36, 2000, false, 10_000),
                    Actor::Host,
                    &none,
                )
                .unwrap();
                for k in 0..1015 {
                    let id = ids();
                    let p = g < groups && k < each;
                    t.add_child(id, mid, s(1 << 20, 0, p, 10_000), Actor::Host, &none)
                        .unwrap();
                    if p {
                        kept.push((mid, id));
                    }
                }
            }
        });
        if net {
            self.set_budgets(
                top,
                Some(Some(NetBudget {
                    bps: 1 << 40,
                    conns: 1 << 20,
                })),
                None,
            )
            .unwrap();
        }
        if held {
            self.with_handles(|net, tree, g| {
                for (k, &(mid, id)) in kept.iter().enumerate() {
                    let holder = if k < 200 { mid } else { kept[k - 1].1 };
                    let ask = rhizo_cap::Ask {
                        rights: Rights::OBSERVE,
                        holder,
                        label: rhizo_cap::Label::new(alloc::format!("{id}").as_bytes()).unwrap(),
                        ..Default::default()
                    };
                    g.grant(
                        tree,
                        net.channels(),
                        Actor::Host,
                        rhizo_cap::Object::Cell(id),
                        ask,
                    )
                    .unwrap();
                }
            });
        }
        // Kills beside it, in turns with it.
        for _ in 0..others {
            let r = ids();
            self.tree_mut(|t| {
                t.add_root(r, s(1 << 40, 5000, false, 100), 0).unwrap();
                for _ in 0..999 {
                    t.add_child(ids(), r, s(1 << 20, 0, false, 100), Actor::Host, &|_| {
                        Limits::ZERO
                    })
                    .unwrap();
                }
            });
            assert_eq!(self.begin_kill(r, Actor::Host), Ok(false));
        }
        for p in &PROBE {
            p.store(0, Ordering::Relaxed);
        }
        let begun = now_ns();
        self.ends.push(End {
            id: top,
            cpu_ns: 0,
            aside: 0,
        });
        self.settle();
        let (mut worst, mut step, mut counted) = (0, 0, 0);
        loop {
            let a = now_ns();
            let more = self.go_on_walks();
            let took = now_ns() - a;
            if step == 0 && self.walks.counting.is_empty() {
                (step, counted) = (took, now_ns() - begun);
            } else {
                worst = worst.max(took);
            }
            if more.is_none() {
                break;
            }
        }
        let all = now_ns() - begun;
        let p = |n: usize| PROBE[n].load(Ordering::Relaxed);
        crate::disk::say(format_args!(
            "PROBE {what}: promoted {} refused {} unfit {} | tree {} handles {} step {} rest {} | part of it {step} | ends counted after {counted} | other parts at most {worst} | all {all}",
            p(4),
            p(5),
            p(6),
            p(1),
            p(2),
            p(3),
            p(7)
        ));
        let left: Vec<u32> = self.tree.get().iter().map(|n| n.id()).collect();
        for id in left {
            self.ends.push(End {
                id,
                cpu_ns: 0,
                aside: 0,
            });
        }
        self.walks.ends = false;
        self.settle();
        assert!(self.tree.get().is_empty());
    }

    /// Audits that dead node `id`, which goes, was to be promoted, if so.
    fn tell_if_unkept(&self, open: &mut Open, id: u32) {
        match &mut open.unkept {
            Unkept::Unfit(unfit) => {
                if let Some((_, why)) = unfit.pop_if(|u| u.0 == id) {
                    tell_unkept(id, why);
                }
            }
            Unkept::All => {
                let (tree, top) = (self.tree.get(), open.walk.top());
                let up = |&id: &u32| tree.get(id).map(|n| n.parent());
                let mut path = core::iter::successors(Some(id), up).take_while(|&id| id != top);
                let promote =
                    |id| tree.get(id).map(|n| n.on_parent_end()) == Some(OnParentEnd::Promote);
                if path.next().is_some_and(promote) && !path.any(promote) {
                    tell_unkept(id, "no memory to keep it");
                }
            }
            Unkept::Noted(_) => {}
        }
    }

    /// [`walk_on`](Self::walk_on) for the walk over the promoted tops, one
    /// after another.
    fn go_over_promoted(&mut self, open: &mut Open, start: u64, ended: &mut usize) -> bool {
        while let Some(&p) = self.walks.promoted.front() {
            let mut next = open.walk.clone();
            while let Some(act) = next.next(self.tree.get()) {
                let (Act::Suspend(id) | Act::Settle(id) | Act::End(id) | Act::Remove(id)) = act;
                let done = match open.stage {
                    Stage::Returning => {
                        self.put_back(id);
                        true
                    }
                    Stage::Removing => {
                        self.remove_dead(id);
                        true
                    }
                    _ if p.admitted => self.move_promoted(id, &p),
                    _ => self.end_promoted(id, &p),
                };
                if !done {
                    return false; // it is asked again
                }
                open.walk = next.clone();
                *ended += 1;
                if *ended >= PART_CELLS || late(start) {
                    return false;
                }
            }
            let (stage, kind) = match open.stage {
                Stage::Moving if p.admitted => {
                    self.tree_mut(|t| t.unmark(p.top)).expect("its own mark");
                    (Stage::Returning, Kind::Suspend)
                }
                Stage::Moving => {
                    self.tree_mut(|t| t.end_lag(p.top)).expect("all applied");
                    self.ask_again();
                    let live = |h: &Self| h.tree.get().get(p.top).is_some_and(|n| !n.is_dead());
                    if live(self) {
                        self.end_under_walk(p.top);
                    }
                    (Stage::Removing, Kind::Kill)
                }
                stage => {
                    if stage == Stage::Returning {
                        let done =
                            self.tree_mut(|t| t.end_lag(p.top).and_then(|()| t.clear(p.top)));
                        done.expect("all applied");
                    }
                    self.walks.ending = HOST;
                    self.walks.promoted.pop_front();
                    self.promoted_out(p.from, |w| w.promoted - 1);
                    self.ask_again();
                    (Stage::Moving, Kind::Suspend)
                }
            };
            open.stage = stage;
            let top = match stage {
                Stage::Moving => self.walks.promoted.front().map(|p| p.top),
                _ => Some(p.top),
            };
            let Some(top) = top else {
                break;
            };
            open.walk = Walk::new(self.tree.get(), top, kind).expect("sealed: it stays");
        }
        true
    }

    /// Cell `id` of promoted `p`'s subtree, stopped, takes what its place in
    /// the tree gives it, and private copies of what it shared in the
    /// domain it left (design D21 of `add-cell-hierarchy`), or ends, with
    /// those below it once they may run. `false` if it must be asked again:
    /// without memory for its policy, or for its copies while what ends
    /// with its former parent still frees some.
    fn move_promoted(&mut self, id: u32, p: &Promoted) -> bool {
        if id != p.top && self.tree_mut(|t| t.apply_lag(id)).is_err() {
            return false;
        }
        let more = self.sync(id);
        memory::RESERVE.add(more);
        let to = self.tree.get().get(p.top).map_or(HOST, |n| n.parent());
        if to == HOST && !self.unshare(id) {
            if self.walks.open.iter().any(|w| w.walk.top() == p.from) {
                return false;
            }
            tell_unkept(id, "no memory for its own copies");
            self.end_node(id);
            self.settle();
        }
        if id == p.top {
            self.pause_if_stopped(id);
            self.adds_moved(id);
            tell_kept(id, to);
        }
        true
    }

    /// Ends cell `id` of the subtree of `p`, promoted but not admitted; its
    /// top's node dies once its record is gone. `false` without memory for
    /// its policy.
    fn end_promoted(&mut self, id: u32, p: &Promoted) -> bool {
        if self.walks.ending != p.top {
            self.walks.ending = p.top;
            self.ask_again();
        }
        if id == p.top {
            self.end_node(id);
            self.settle();
            return true;
        }
        if self.tree_mut(|t| t.apply_lag(id)).is_err() {
            return false;
        }
        self.end_under_walk(id);
        true
    }

    /// Marks sealed `top`, `left` live cells below it at most, if there is
    /// memory for their table.
    fn stage(&mut self, top: u32, left: usize) -> Stage {
        match self.mark(top, left) {
            Ok(()) => Stage::Marked,
            Err(_) => Stage::Unmarked(PART_CELLS),
        }
    }

    /// Ends cell `id`, wherever it is, under a walk: its node is dead then.
    fn end_under_walk(&mut self, id: u32) {
        self.end_node(id);
        self.settle(); // it had just ended on another CPU
        if self.tree.get().get(id).is_some_and(|n| !n.is_dead()) {
            // No cell behind it: the walk goes on all the same.
            self.ends.push(End {
                id,
                cpu_ns: 0,
                aside: 0,
            });
            self.settle();
        }
    }

    /// Removes dead node `id`, nothing left below it: its parent gets back
    /// what it kept of it. The rest of what [`settle`](Self::settle) does
    /// for a descendant that goes, the cell's own end did: `release_sockets`
    /// and `cell_left` for a live cell, already taken from the scheduler,
    /// and for a template, out of its list; `end_suspended` for a suspended
    /// one, network, handles, signals and place in `suspended`.
    fn remove_dead(&mut self, id: u32) {
        let (cpu_ns, aside) = self.walks.dead.remove(&id).unwrap_or_default();
        self.ends.push(End { id, cpu_ns, aside });
        self.settle();
    }

    /// Asks again for the ends that waited for a walk below their cells.
    pub(super) fn ask_again(&mut self) {
        self.ends.append(&mut self.walks.waiting);
        self.settle();
    }
}
