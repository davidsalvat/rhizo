//! Kills of a subtree in parts (change `tree-in-parts`, design D2, D3, D5
//! and D6): the host's loop asks for a part once a turn
//! ([`Host::go_on_walks`]) and runs cells in between.
#![cfg_attr(
    not(feature = "ktest"),
    allow(
        dead_code,
        reason = "the control kernel opens walks with task 3.5 of `tree-in-parts`"
    )
)]

use super::*;
use alloc::collections::BTreeMap;
use rhizo_cap::walk::{Act, Kind, Walk};
use rhizo_cap::{Actor, Error as TreeError};

/// Most cells one part ends, and most a subtree killed at once has; few in
/// the in-kernel tests, so that small kills have several parts.
pub const PART_CELLS: usize = if cfg!(feature = "ktest") { 8 } else { 512 };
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
    /// Ends of cells above an open walk, asked again once one ends.
    above: Vec<End>,
}

#[derive(Debug, Clone)]
struct Open {
    walk: Walk,
    /// The live cells left to end, at most; those counted so far while it
    /// counts.
    left: usize,
    stage: Stage,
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
}

impl Walks {
    pub(super) const fn new() -> Self {
        Self {
            open: Vec::new(),
            turn: 0,
            due: 0,
            dead: BTreeMap::new(),
            above: Vec::new(),
        }
    }

    /// Cell `end` ended under a walk: its node stays until the walk comes,
    /// and all its limit set aside, which its parent gets back only then.
    pub(super) fn died(&mut self, end: &End) {
        self.dead.insert(end.id, (end.cpu_ns, end.aside));
    }

    /// `end` is asked again once a walk below its cell ended.
    pub(super) fn wait_above(&mut self, end: End) {
        self.above.push(end);
    }

    /// The frames set aside for cell `id`, which ended and whose node waits
    /// for a walk over it or below it: they go with the node.
    pub(super) fn aside_of(&mut self, id: u32) -> Option<&mut u64> {
        let above = self.above.iter_mut().find(|e| e.id == id);
        above
            .map(|e| &mut e.aside)
            .or_else(|| self.dead.get_mut(&id).map(|d| &mut d.1))
    }

    /// The host goes: every end not applied to the tree.
    pub(super) fn drain(&mut self) -> impl Iterator<Item = End> {
        self.open.clear();
        let dead = core::mem::take(&mut self.dead).into_iter();
        let dead = dead.map(|(id, (cpu_ns, aside))| End { id, cpu_ns, aside });
        dead.chain(core::mem::take(&mut self.above))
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
        let tree = self.tree.get();
        let below = |w: &Open| tree.is_ancestor(id, w.walk.top());
        if tree.closing_top(id).is_some() || self.walks.open.iter().any(below) {
            return Err(TreeError::Closing);
        }
        // Counts: it does not act on what it passes.
        let walk = Walk::new(tree, id, Kind::Suspend).ok_or(TreeError::NotFound)?;
        let mut peek = walk.clone();
        if (0..PART_CELLS).any(|_| peek.next(tree).is_none()) || peek.next(tree).is_none() {
            return self.kill_tree(id, by).map(|()| true);
        }
        (self.walks.open.try_reserve(1)).map_err(|_| TreeError::NoMemory)?;
        self.tree_mut(|t| t.seal(id))?;
        self.walks.open.push(Open {
            walk,
            left: 0,
            stage: Stage::Counting,
        });
        Ok(false)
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
        let mut ended = 0;
        while !self.walks.open.is_empty() {
            let at = self.walks.turn % self.walks.open.len();
            let mut open = self.walks.open[at].clone();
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
        let now = now_ns();
        self.walks.due = now + (now - start);
        (!self.walks.open.is_empty()).then_some(self.walks.due)
    }

    /// Goes on with walk `open` in the part that began at `start` and
    /// `ended` that many cells: `true` once the walk is done.
    fn walk_on(&mut self, open: &mut Open, start: u64, ended: &mut usize) -> bool {
        let top = open.walk.top();
        #[cfg(not(feature = "ktest"))]
        let most = WALK_NS;
        #[cfg(feature = "ktest")]
        let most = WALK_NS.load(Ordering::Relaxed);
        let late = || now_ns() - start >= most;
        if open.stage == Stage::Counting {
            let tree = self.tree.get();
            for n in 1.. {
                match open.walk.next(tree) {
                    Some(act) => open.left += usize::from(matches!(act, Act::Suspend(_))),
                    None => break,
                }
                if n % COUNTED == 0 && late() {
                    return false;
                }
            }
            open.walk = Walk::new(tree, top, Kind::Kill).expect("sealed: it stays");
            open.stage = self.stage(top, open.left);
        }
        while let Some(act) = open.walk.next(self.tree.get()) {
            match act {
                Act::End(id) => {
                    self.end_under_walk(id);
                    open.left = open.left.saturating_sub(1);
                    continue; // its node is next
                }
                Act::Remove(id) | Act::Suspend(id) | Act::Settle(id) => self.remove_dead(id),
            }
            *ended += 1;
            match &mut open.stage {
                // In one turn, however long, until its cells stop.
                Stage::Unmarked(left) if *left > 1 => *left -= 1,
                Stage::Unmarked(_) => open.stage = self.stage(top, open.left),
                _ if *ended >= PART_CELLS || late() => return false,
                _ => {}
            }
        }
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
    /// what it kept of it.
    fn remove_dead(&mut self, id: u32) {
        let (cpu_ns, aside) = self.walks.dead.remove(&id).unwrap_or_default();
        self.ends.push(End { id, cpu_ns, aside });
        self.settle();
    }

    /// Asks again for the ends that waited for a walk below their cells.
    pub(super) fn ask_again(&mut self) {
        self.ends.append(&mut self.walks.above);
        self.settle();
    }
}
