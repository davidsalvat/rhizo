//! The domains with work on one CPU while there are many: in a balanced
//! tree, so that a pick does not look at each (change
//! `pick-domains-from-a-tree`).

use super::{Dom, before};
use alloc::vec::Vec;
use core::cmp::Ordering;

/// How many domains a pick looks at one by one; with more on a CPU, they go
/// in a [`Tree`], and back in a list once they are half as many.
pub(super) const FEW: usize = 64;

/// No node.
const NONE: u32 = u32::MAX;
/// More than the height of a tree with a node for each `u32`.
const HEIGHT: usize = 48;

/// A domain in the tree of a CPU, at its index in
/// [`Fair::domains`](super::Fair).
#[derive(Debug, Clone, Copy)]
pub(super) struct Node {
    /// Its virtual time on this CPU's clock, and once it ran a slice more.
    vtime: u64,
    finish: u64,
    /// The node that finishes first of those at and below this one.
    first: u32,
    weight: u32,
    /// The order in which the domains got work here.
    turn: u32,
    /// Those before it and after it.
    kids: [u32; 2],
    height: u32,
}

const EMPTY: Node = Node {
    vtime: 0,
    finish: 0,
    first: NONE,
    weight: 0,
    turn: 0,
    kids: [NONE; 2],
    height: 0,
};

/// The domains with work on one CPU, by virtual time, then the heaviest, then
/// the first that came. Balanced (AVL), each node with the first to finish
/// below it.
#[derive(Debug, Clone)]
pub(super) struct Tree {
    /// Whether the domains are in it.
    pub on: bool,
    pub nodes: Vec<Node>,
    root: u32,
    pub len: usize,
    /// The sum of the weights of all of them.
    pub weight: u64,
    /// The domain last taken from, the only one whose lane here may be
    /// empty.
    pub taken: Option<u32>,
    turns: u32,
}

impl Default for Tree {
    fn default() -> Self {
        Self {
            on: false,
            nodes: Vec::new(),
            root: NONE,
            len: 0,
            weight: 0,
            taken: None,
            turns: 0,
        }
    }
}

/// The nodes from the root to one, and the side taken at each.
struct Path {
    at: [(u32, bool); HEIGHT],
    len: usize,
}

impl Path {
    fn push(&mut self, node: u32, right: bool) {
        self.at[self.len] = (node, right);
        self.len += 1;
    }
}

impl Tree {
    /// Forgets them all.
    pub fn clear(&mut self) {
        self.nodes.clear();
        (self.on, self.root, self.len) = (false, NONE, 0);
        (self.weight, self.taken, self.turns) = (0, None, 0);
    }

    /// Adds domain `d`, which got work on this CPU, `q`.
    pub fn add(&mut self, domains: &[Dom], d: u32, q: usize) {
        self.number(domains, d, q);
        self.insert(d);
    }

    /// Puts the domains of `list` in it, which is empty, and empties `list`:
    /// quicker than one by one.
    pub fn fill(&mut self, domains: &[Dom], list: &mut Vec<u32>, q: usize) {
        list.iter().for_each(|&d| self.number(domains, d, q));
        list.sort_unstable_by(|&a, &b| match self.after(&self.nodes[a as usize], b) {
            true => Ordering::Greater,
            false => Ordering::Less, // none is equal
        });
        self.root = self.halve(list);
        self.on = true;
        list.clear();
    }

    /// The root of a tree of `sorted`.
    fn halve(&mut self, sorted: &[u32]) -> u32 {
        let half = sorted.len() / 2;
        let Some(&at) = sorted.get(half) else {
            return NONE;
        };
        let kids = [&sorted[..half], &sorted[half + 1..]];
        self.nodes[at as usize].kids = kids.map(|side| self.halve(side));
        self.pull(at);
        at
    }

    /// Counts domain `d`, the last to come, and sets its node, in no place.
    fn number(&mut self, domains: &[Dom], d: u32, q: usize) {
        if self.nodes.len() < domains.len() {
            self.nodes.resize(domains.len(), EMPTY); // its room is taken
        }
        let dom = &domains[d as usize];
        self.turns += 1;
        self.len += 1;
        self.weight += dom.account.weight;
        self.nodes[d as usize].weight = dom.account.weight as u32;
        self.nodes[d as usize].turn = self.turns;
        self.set(dom, d, q);
    }

    /// Sets the times of domain `d`'s node, in no place.
    fn set(&mut self, dom: &Dom, d: u32, q: usize) {
        let vtime = dom.vtime(q);
        let finish = vtime.wrapping_add(dom.account.slice);
        let node = &mut self.nodes[d as usize];
        (node.vtime, node.finish, node.kids) = (vtime, finish, [NONE; 2]);
    }

    /// Whether [`add`](Self::add) can no longer number what comes.
    pub fn worn(&self) -> bool {
        self.turns == u32::MAX
    }

    /// Domain `d`, which is here, has another virtual time.
    pub fn moved(&mut self, domains: &[Dom], d: u32, q: usize) {
        self.cut(d);
        self.set(&domains[d as usize], d, q);
        self.insert(d);
    }

    /// Domain `d` has no work here any more.
    pub fn remove(&mut self, domains: &mut [Dom], d: u32, q: usize) {
        self.cut(d);
        self.len -= 1;
        self.weight -= domains[d as usize].account.weight;
        domains[d as usize].lanes[q].listed = false;
    }

    /// Of the domains whose virtual time has not passed `now`, the one that
    /// would finish a slice first, or else the one least past it (then the
    /// heaviest), whose lane here a cell is to be taken from; and the later
    /// of `now` and its virtual time.
    pub fn first(&mut self, domains: &mut [Dom], q: usize, now: u64) -> Option<(u32, u64)> {
        if let Some(d) = self.taken.take()
            && let lane = &domains[d as usize].lanes[q]
            && lane.listed
            && lane.heap.is_empty()
        {
            self.remove(domains, d, q);
        }
        let (mut at, mut best, mut last) = (self.root, NONE, NONE);
        while let Some(node) = self.nodes.get(at as usize) {
            crate::looked();
            last = at;
            if before(now, node.vtime) {
                at = node.kids[0];
                continue;
            }
            if let Some(left) = self.nodes.get(node.kids[0] as usize) {
                best = self.sooner(best, left.first);
            }
            best = self.sooner(best, at);
            at = node.kids[1];
        }
        if best != NONE {
            self.taken = Some(best);
            return Some((best, now));
        }
        // Only ever went left: the first of all, if any.
        let vtime = self.nodes.get(last as usize)?.vtime;
        self.taken = Some(last);
        Some((last, vtime))
    }

    /// The slices of all of them changed.
    pub fn resliced(&mut self, domains: &[Dom]) {
        self.reslice(domains, self.root);
    }

    fn reslice(&mut self, domains: &[Dom], at: u32) {
        let Some(&Node { kids, vtime, .. }) = self.nodes.get(at as usize) else {
            return;
        };
        kids.into_iter().for_each(|kid| self.reslice(domains, kid));
        let slice = domains[at as usize].account.slice;
        self.nodes[at as usize].finish = vtime.wrapping_add(slice);
        self.pull(at);
    }

    /// The domains here in the order they got work, into `list`, and forgets
    /// them.
    pub fn list(&mut self, domains: &[Dom], q: usize, list: &mut Vec<u32>) {
        let here = (0..domains.len()).filter(|&d| domains[d].lanes[q].listed);
        list.extend(here.map(|d| d as u32));
        list.sort_unstable_by_key(|&d| self.nodes[d as usize].turn);
        self.clear();
    }

    /// Of two nodes, the one that finishes first, then the first that came.
    #[inline]
    fn sooner(&self, a: u32, b: u32) -> u32 {
        let Some(x) = self.nodes.get(a as usize) else {
            return b;
        };
        let y = &self.nodes[b as usize];
        match x.finish == y.finish {
            true if x.turn < y.turn => a,
            false if before(x.finish, y.finish) => a,
            _ => b,
        }
    }

    /// Whether `node` goes after the one at `at`.
    #[inline]
    fn after(&self, node: &Node, at: u32) -> bool {
        let other = &self.nodes[at as usize];
        match other.vtime == node.vtime {
            true => (other.weight, node.turn) > (node.weight, other.turn),
            false => before(other.vtime, node.vtime),
        }
    }

    fn height(&self, at: u32) -> u32 {
        self.nodes.get(at as usize).map_or(0, |n| n.height)
    }

    /// Node `at` from the two below it.
    #[inline]
    fn pull(&mut self, at: u32) {
        let (mut height, mut first) = (0, at);
        for kid in self.nodes[at as usize].kids {
            if let Some(kid) = self.nodes.get(kid as usize) {
                height = height.max(kid.height);
                first = self.sooner(first, kid.first);
            }
        }
        let node = &mut self.nodes[at as usize];
        (node.height, node.first) = (height + 1, first);
    }

    /// Puts the node below `at` on the side `right` in its place, and
    /// returns it.
    fn rotate(&mut self, at: u32, right: bool) -> u32 {
        let up = self.nodes[at as usize].kids[usize::from(right)];
        let inner = self.nodes[up as usize].kids[usize::from(!right)];
        self.nodes[at as usize].kids[usize::from(right)] = inner;
        self.nodes[up as usize].kids[usize::from(!right)] = at;
        self.pull(at);
        self.pull(up);
        up
    }

    /// Node `at` from the two below it, balanced; what is in its place.
    #[inline]
    fn balance(&mut self, at: u32) -> u32 {
        crate::looked();
        let kids = self.nodes[at as usize].kids;
        let [left, right] = kids.map(|kid| self.height(kid));
        if left.abs_diff(right) <= 1 {
            self.pull(at);
            return at;
        }
        let side = right > left;
        let kid = kids[usize::from(side)];
        let inner = self.nodes[kid as usize].kids[usize::from(!side)];
        let outer = self.nodes[kid as usize].kids[usize::from(side)];
        if self.height(inner) > self.height(outer) {
            self.nodes[at as usize].kids[usize::from(side)] = self.rotate(kid, !side);
        }
        self.rotate(at, side)
    }

    /// `at` is what is below the end of `path` now.
    fn mend(&mut self, path: &Path, mut at: u32) {
        for &(node, right) in path.at[..path.len].iter().rev() {
            self.nodes[node as usize].kids[usize::from(right)] = at;
            at = self.balance(node);
        }
        self.root = at;
    }

    /// Puts domain `d`, whose node is set, in its place.
    fn insert(&mut self, d: u32) {
        self.pull(d);
        let path = self.path_to(&self.nodes[d as usize], NONE);
        self.mend(&path, d);
    }

    /// The path to `node`'s place, or to `end`, itself.
    fn path_to(&self, node: &Node, end: u32) -> Path {
        let mut path = Path {
            at: [(NONE, false); HEIGHT],
            len: 0,
        };
        let mut at = self.root;
        while at != end {
            crate::looked();
            let right = self.after(node, at);
            path.push(at, right);
            at = self.nodes[at as usize].kids[usize::from(right)];
        }
        path
    }

    /// Takes domain `d` out.
    fn cut(&mut self, d: u32) {
        let node = self.nodes[d as usize];
        let mut path = self.path_to(&node, d);
        let [left, right] = node.kids;
        if left == NONE || right == NONE {
            return self.mend(&path, left.min(right)); // the other, or none
        }
        // The next one goes in its place.
        let place = path.len;
        path.push(d, true);
        let mut next = right;
        while self.nodes[next as usize].kids[0] != NONE {
            path.push(next, false);
            next = self.nodes[next as usize].kids[0];
        }
        let below = self.nodes[next as usize].kids[1];
        self.nodes[next as usize].kids = node.kids;
        path.at[place].0 = next;
        self.mend(&path, below);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Fair, WHOLE};
    use super::{NONE, Tree};
    use crate::{SLICE_NS, Scheduler, tests::LOOKS};
    use alloc::vec::Vec;
    use proptest::prelude::*;

    #[derive(Debug, Clone)]
    enum Op {
        Take(usize),
        Oldest,
        Requeue(usize, u64),
        Sleep(usize, u64, u64),
        Remove(u32),
        Weigh(u32, u32),
        Move(u32, u32),
        Tick(u64),
    }

    fn op() -> impl Strategy<Value = Op> {
        // Whole slices often, so that times tie.
        let ns = || prop_oneof![4 => Just(SLICE_NS), 2 => Just(2 * SLICE_NS), 1 => 0..2 * SLICE_NS, 1 => Just(0u64)];
        let weight = prop_oneof![Just(100u32), Just(200), 1u32..=10_000];
        prop_oneof![
            30 => (0usize..4).prop_map(Op::Take),
            1 => Just(Op::Oldest),
            30 => (0usize..4, ns()).prop_map(|(c, ns)| Op::Requeue(c, ns)),
            6 => (0usize..4, ns(), 0..9 * SLICE_NS).prop_map(|(c, ns, d)| Op::Sleep(c, ns, d)),
            4 => (0u32..80).prop_map(Op::Remove),
            1 => (0u32..40, weight).prop_map(|(d, w)| Op::Weigh(d, w)),
            1 => (0u32..80, 0u32..40).prop_map(|(k, d)| Op::Move(k, d)),
            6 => (0..2 * SLICE_NS).prop_map(Op::Tick),
        ]
    }

    /// Every domain with work is in the tree once, in order; the tree is
    /// balanced, each node knows the first to finish below it, and the weights
    /// add up.
    fn check(f: &Fair) {
        for (q, tree) in f.trees.iter().enumerate().filter(|t| t.1.on) {
            let mut order = Vec::new();
            below(tree, tree.root, &mut order);
            for pair in order.windows(2) {
                assert!(tree.after(&tree.nodes[pair[1] as usize], pair[0]));
            }
            for &d in &order {
                let (dom, node) = (&f.domains[d as usize], &tree.nodes[d as usize]);
                assert!(dom.lanes[q].listed && node.vtime == dom.vtime(q));
                assert_eq!(node.finish, node.vtime.wrapping_add(dom.account.slice));
                assert!(!dom.lanes[q].heap.is_empty() || tree.taken == Some(d));
            }
            let here = f.domains.iter().filter(|d| d.lanes[q].listed);
            assert_eq!([here.clone().count(), tree.len], [order.len(); 2]);
            assert_eq!(here.map(|d| d.account.weight).sum::<u64>(), tree.weight);
        }
    }

    /// The nodes at and below `at`, in order; its height and the first to
    /// finish there.
    fn below(tree: &Tree, at: u32, order: &mut Vec<u32>) -> (u32, u32) {
        if at == NONE {
            return (0, NONE);
        }
        let node = &tree.nodes[at as usize];
        let (left, first) = below(tree, node.kids[0], order);
        order.push(at);
        let (right, last) = below(tree, node.kids[1], order);
        assert!(left.abs_diff(right) <= 1, "balanced");
        let mut soonest = tree.sooner(first, at);
        if last != NONE {
            soonest = tree.sooner(soonest, last);
        }
        assert_eq!((node.first, node.height), (soonest, left.max(right) + 1));
        (node.height, soonest)
    }

    fn sched(cpus: usize, few: usize) -> Scheduler<u32, Fair> {
        let mut s = Scheduler::fair(cpus);
        s.shares().few = few;
        s
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1000))]
        /// The tree chooses as looking at each domain does, ties included.
        #[test]
        fn the_tree_chooses_as_the_list_does(
            cpus in 1usize..=4,
            few in 1usize..12,
            cells in prop::collection::vec((0u32..40, prop_oneof![Just(100u32), Just(200), 1u32..=10_000]), 2..80),
            ops in prop::collection::vec(op(), 1..600),
        ) {
            let mut both = [sched(cpus, few), sched(cpus, usize::MAX)];
            for s in &mut both {
                (0..40).for_each(|d| s.shares().set_domain(d, 100));
                for (key, &(d, w)) in cells.iter().enumerate() {
                    s.shares().set_domain(d, w);
                    s.shares().set_cell(key as u32, d, WHOLE / 4, Vec::new());
                }
                (0..cells.len() as u32).for_each(|key| _ = s.place(key));
            }
            let mut running = [None; 4];
            let mut now = 0;
            for op in ops {
                let [a, b] = &mut both;
                match op {
                    Op::Take(c) if c < cpus && running[c].is_none() => {
                        running[c] = a.next(c, now);
                        prop_assert_eq!(running[c], b.next(c, now));
                    }
                    Op::Oldest if running[0].is_none() => {
                        running[0] = a.next_oldest(now);
                        prop_assert_eq!(running[0], b.next_oldest(now));
                    }
                    Op::Requeue(c, ns) => {
                        if let Some(key) = running[c].take() {
                            now += ns;
                            a.requeue_charged(c, key, || (ns, now));
                            b.requeue_charged(c, key, || (ns, now));
                        }
                    }
                    Op::Sleep(c, ns, d) => {
                        if let Some(key) = running[c].take() {
                            now += ns;
                            for s in [a, b] {
                                s.charge(c, key, ns, now);
                                s.sleep(key, now + d);
                            }
                        }
                    }
                    Op::Remove(key) if (key as usize) < cells.len() && !running.contains(&Some(key)) => {
                        for s in [a, b] {
                            match s.remove(key).expect("in the scheduler").1 {
                                Some(t) => s.sleep(key, t),
                                None => _ = s.place(key),
                            }
                        }
                    }
                    Op::Weigh(d, w) => [a, b].into_iter().for_each(|s| s.shares().set_domain(d, w)),
                    Op::Move(key, d) if (key as usize) < cells.len() => {
                        for s in [a, b] {
                            s.shares().set_cell(key, d, WHOLE / 4, Vec::new());
                        }
                    }
                    Op::Tick(d) => now += d,
                    _ => {}
                }
                if !both[0].shares().dirty {
                    check(both[0].shares());
                }
            }
            let [a, b] = &mut both;
            for d in 0..a.shares().domains.len() {
                prop_assert_eq!(a.shares().domains[d].charged, b.shares().domains[d].charged);
            }
        }
    }

    /// Of domains equally far past the clock, the heaviest one
    /// goes first, then the first that came, in a tree as in a list.
    #[test]
    fn equal_times_go_by_weight_then_by_turn() {
        let order = |few| {
            let mut s = sched(1, few);
            for (d, weight) in [100, 200, 300, 300].into_iter().enumerate() {
                s.shares().set_domain(d as u32, weight);
                s.shares().set_cell(d as u32, d as u32, WHOLE, Vec::new());
                s.place(d as u32);
            }
            s.next(0, 0); // the queues are learnt
            s.requeue_charged(0, 0, || (SLICE_NS, 0));
            let f = s.shares();
            let past = f.clocks[0].vtime + (1 << 50);
            f.domains.iter_mut().for_each(|d| d.account.vtime = past);
            f.dirty = true;
            [(); 4].map(|()| s.next(0, 0))
        };
        assert_eq!(order(1), [2, 3, 1, 0].map(Some));
        assert_eq!(order(usize::MAX), order(1));
    }

    /// However many domains there are and however their times coincide, a turn
    /// looks at a few on each level of the tree.
    #[test]
    fn a_turn_looks_at_a_few_domains() {
        for domains in [100u32, 1000, 10_000] {
            let mut s = sched(1, super::FEW);
            for d in 0..domains {
                s.shares().set_domain(d, 100);
                s.shares().set_cell(d, d, WHOLE, Vec::new());
                s.place(d);
            }
            let (levels, mut now) = (domains.ilog2() as usize + 1, 0);
            for turn in 0..3 * domains {
                LOOKS.set(0);
                let key = s.next(0, now).expect("has work");
                now += SLICE_NS;
                s.requeue_charged(0, key, || (SLICE_NS, now));
                // The first turn learns the queues.
                let most = if turn == 0 { usize::MAX } else { 8 * levels };
                assert!(LOOKS.get() <= most, "{} looks", LOOKS.get());
            }
        }
    }
}
