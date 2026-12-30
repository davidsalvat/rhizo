//! The domains with work on one CPU while there are many: in a balanced
//! tree, so that a pick does not look at each (change
//! `pick-domains-from-a-tree`).

use super::before;
use alloc::vec::Vec;

/// How many domains a pick looks at one by one; with more on a CPU, they go
/// in a [`Tree`], and back in a list once they are half as many.
pub(super) const FEW: usize = 64;

/// No node.
const NONE: u32 = u32::MAX;
/// More than the height of a tree with a node for each `u32`.
const HEIGHT: usize = 48;

/// A domain in the tree of a CPU, at its place in
/// [`Fair::domains`](super::Fair).
#[derive(Debug, Clone, Copy)]
pub(super) struct Node {
    /// Its virtual time here, and once it ran a slice more.
    vtime: u64,
    finish: u64,
    /// The node that finishes first of those at and below this one.
    first: u32,
    /// Those before it and after it.
    kids: [u32; 2],
    height: u32,
}

/// A domain to put in a tree: its virtual time, and once it ran a slice more,
/// both from the clock's, and its place.
pub(super) type Entry = (i64, i64, u32);

const EMPTY: Node = Node {
    vtime: 0,
    finish: 0,
    first: NONE,
    kids: [NONE; 2],
    height: 0,
};

/// The domains with work on one CPU, by virtual time, then the first to
/// finish. Balanced (AVL), each node with the first to finish below it.
#[derive(Debug, Clone)]
pub(super) struct Tree {
    /// Whether the domains are in it.
    pub on: bool,
    pub nodes: Vec<Node>,
    root: u32,
    /// The domain last taken from, the only one whose lane here may be
    /// empty.
    pub taken: Option<u32>,
}

impl Default for Tree {
    fn default() -> Self {
        Self {
            on: false,
            nodes: Vec::new(),
            root: NONE,
            taken: None,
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
        (self.on, self.root, self.taken) = (false, NONE, None);
    }

    /// Puts in it the domains of `order` and none else, once it has sorted
    /// them: quicker than one by one. A time in `order` is what it is past
    /// `now`.
    pub fn fill(&mut self, order: &mut [Entry], now: u64) {
        order.sort_unstable();
        self.clear();
        let nodes = order.iter().map(|e| e.2 as usize + 1).max().unwrap_or(0);
        if self.nodes.len() < nodes {
            self.nodes.resize(nodes, EMPTY); // its room is taken
        }
        self.root = self.halve(order, now).0;
        self.on = true;
    }

    /// The root of a tree of `sorted`, its height and the first to finish
    /// there. Each node is written once, and none is read.
    fn halve(&mut self, sorted: &[Entry], now: u64) -> (u32, u32, (i64, u32)) {
        let half = sorted.len() / 2;
        let Some(&(vtime, finish, at)) = sorted.get(half) else {
            return (NONE, 0, (i64::MAX, NONE));
        };
        let (left, before, a) = self.halve(&sorted[..half], now);
        let (right, after, b) = self.halve(&sorted[half + 1..], now);
        let first = a.min((finish, at)).min(b);
        let height = before.max(after) + 1;
        self.nodes[at as usize] = Node {
            vtime: now.wrapping_add_signed(vtime),
            finish: now.wrapping_add_signed(finish),
            first: first.1,
            kids: [left, right],
            height,
        };
        (at, height, first)
    }

    /// Sets the times of domain `d`'s node, in no place.
    pub fn set(&mut self, d: u32, (vtime, finish): (u64, u64)) {
        if self.nodes.len() <= d as usize {
            self.nodes.resize(d as usize + 1, EMPTY); // its room is taken
        }
        let node = &mut self.nodes[d as usize];
        (node.vtime, node.finish, node.kids) = (vtime, finish, [NONE; 2]);
    }

    /// Adds domain `d`, which got work here.
    pub fn add(&mut self, d: u32, times: (u64, u64)) {
        self.set(d, times);
        self.insert(d);
    }

    /// Domain `d`, which is here, has other times.
    pub fn moved(&mut self, d: u32, times: (u64, u64)) {
        let node = &self.nodes[d as usize];
        if (node.vtime, node.finish) != times {
            self.cut(d);
            self.add(d, times);
        }
    }

    /// Takes domain `d`, which has no work here any more, out.
    pub fn remove(&mut self, d: u32) {
        self.cut(d);
        self.taken = self.taken.filter(|&t| t != d);
    }

    /// Of the domains whose virtual time has not passed `now`, the one that
    /// would finish a slice first, or else the one least past it; and the
    /// later of `now` and its virtual time.
    pub fn first(&self, now: u64) -> Option<(u32, u64)> {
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
            return Some((best, now));
        }
        // Only ever went left: the first of all, if any.
        Some((last, self.nodes.get(last as usize)?.vtime))
    }

    /// Of two nodes, the one that finishes first.
    #[inline]
    fn sooner(&self, a: u32, b: u32) -> u32 {
        let Some(x) = self.nodes.get(a as usize) else {
            return b;
        };
        match before(self.nodes[b as usize].finish, x.finish) {
            true => b,
            false => a,
        }
    }

    /// Whether node `a` goes after node `b`.
    #[inline]
    fn after(&self, a: u32, b: u32) -> bool {
        let (x, y) = (&self.nodes[a as usize], &self.nodes[b as usize]);
        if x.vtime != y.vtime {
            return before(y.vtime, x.vtime);
        }
        match x.finish == y.finish {
            true => a > b,
            false => before(y.finish, x.finish),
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
        let path = self.path_to(d, NONE);
        self.mend(&path, d);
    }

    /// The path to the place of node `d`, or to `end`, itself.
    fn path_to(&self, d: u32, end: u32) -> Path {
        let mut path = Path {
            at: [(NONE, false); HEIGHT],
            len: 0,
        };
        let mut at = self.root;
        while at != end {
            crate::looked();
            let right = self.after(d, at);
            path.push(at, right);
            at = self.nodes[at as usize].kids[usize::from(right)];
        }
        path
    }

    /// Takes domain `d` out.
    fn cut(&mut self, d: u32) {
        let node = self.nodes[d as usize];
        let mut path = self.path_to(d, d);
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
    use super::super::{Fair, Lane, Share, WHOLE};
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

    /// Every domain listed is in the tree once, in order; the tree is
    /// balanced and each node knows the first to finish below it.
    fn check(f: &Fair) {
        for (q, tree) in f.trees.iter().enumerate().filter(|t| t.1.on) {
            let mut order = Vec::new();
            let clock = &f.clocks[q];
            below(tree, tree.root, &mut order);
            for pair in order.windows(2) {
                assert!(tree.after(pair[1], pair[0]));
            }
            for &d in &order {
                let (lane, node) = (&f.domains[d as usize].lanes[q], &tree.nodes[d as usize]);
                assert_eq!((node.vtime, node.finish), lane.account.times());
                assert!(!lane.heap.is_empty() || tree.taken == Some(d));
            }
            order.sort_unstable();
            let mut listed = clock.present.clone();
            listed.sort_unstable();
            assert_eq!(order, listed);
            let work = f.domains.iter().map(|d| &d.lanes[q]);
            let mut work = work.filter(|l| !l.heap.is_empty());
            assert!(work.all(|l| l.listed != super::super::NOWHERE));
        }
    }

    /// What looking at each domain would choose for `cpu` to run from its own
    /// queue: all that no other would finish before.
    fn chosen(f: &Fair, cpu: usize) -> Vec<u32> {
        let now = f.clocks[cpu].vtime;
        let work = f.domains.iter().map(|d| (d.id, &d.lanes[cpu]));
        let work: Vec<_> = work.filter(|(_, l)| !l.heap.is_empty()).collect();
        let lead = |l: &Lane| l.account.vtime.wrapping_sub(now) as i64;
        let on = work.iter().map(|(_, l)| lead(l)).min().unwrap_or(0).max(0);
        let may = work.into_iter().filter(|(_, l)| lead(l) <= on);
        let may: Vec<_> = may.collect();
        let ends = |l: &Lane| lead(l) + l.account.slice as i64;
        let first = may.iter().map(|(_, l)| ends(l)).min();
        let first = may.into_iter().filter(|(_, l)| Some(ends(l)) == first);
        first.map(|(id, _)| id).collect()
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
        let finish = |at: u32| tree.nodes[at as usize].finish;
        assert_eq!(finish(node.first), finish(soonest));
        assert_eq!(node.height, left.max(right) + 1);
        (node.height, soonest)
    }

    fn sched(cpus: usize, few: usize) -> Scheduler<u32, Fair> {
        let mut s = Scheduler::fair(cpus);
        s.shares().few = few;
        s
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1000))]
        /// The tree chooses as looking at each domain does.
        #[test]
        fn the_tree_chooses_as_the_list_does(
            cpus in 1usize..=4,
            few in 4usize..12,
            cells in prop::collection::vec((0u32..40, prop_oneof![Just(100u32), Just(200), 1u32..=10_000]), 2..80),
            ops in prop::collection::vec(op(), 1..600),
        ) {
            let mut s = sched(cpus, few);
            (0..40).for_each(|d| s.shares().set_domain(d, 100));
            for (key, &(d, w)) in cells.iter().enumerate() {
                s.shares().set_domain(d, w);
                s.shares().set_cell(key as u32, d, WHOLE / 4, Vec::new());
            }
            (0..cells.len() as u32).for_each(|key| _ = s.place(key));
            let mut running = [None; 4];
            let mut now = 0;
            for op in ops {
                match op {
                    Op::Take(c) if c < cpus && running[c].is_none() => {
                        s.refresh();
                        s.wake_due(c, now, |_| ());
                        s.shares().idle(c);
                        let may = chosen(s.shares(), c);
                        running[c] = s.next(c, now);
                        if let Some(key) = running[c] && !may.is_empty() {
                            let f = s.shares();
                            let d = f.domains[f.cell(key).expect("known").dom as usize].id;
                            prop_assert!(may.contains(&d), "{} of {:?}", d, may);
                        }
                    }
                    Op::Oldest if running[0].is_none() => running[0] = s.next_oldest(now),
                    Op::Requeue(c, ns) => {
                        if let Some(key) = running[c].take() {
                            now += ns;
                            s.requeue_charged(c, key, || (ns, now));
                        }
                    }
                    Op::Sleep(c, ns, d) => {
                        if let Some(key) = running[c].take() {
                            now += ns;
                            s.charge(c, key, ns, now);
                            s.sleep(key, now + d);
                        }
                    }
                    Op::Remove(key) if (key as usize) < cells.len() && !running.contains(&Some(key)) => {
                        match s.remove(key).expect("in the scheduler").1 {
                            Some(t) => s.sleep(key, t),
                            None => _ = s.place(key),
                        }
                    }
                    Op::Weigh(d, w) => s.shares().set_domain(d, w),
                    Op::Move(key, d) if (key as usize) < cells.len() => {
                        s.shares().set_cell(key, d, WHOLE / 4, Vec::new());
                        s.shares().retain(|_| true);
                    }
                    Op::Tick(d) => now += d,
                    _ => {}
                }
                s.refresh();
                check(s.shares());
            }
        }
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
                // The first learns the queues, and its slice is the longest
                // so far: the next makes the tree.
                assert!(turn < 2 || s.shares().trees[0].on, "a list, not a tree");
                let most = if turn < 2 { usize::MAX } else { 8 * levels };
                assert!(LOOKS.get() <= most, "{} looks", LOOKS.get());
            }
        }
    }
}
