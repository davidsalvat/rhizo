//! The shares of the cells, computed again where the tree changed (design D9
//! of `tree-in-parts`). [`Fair`] keeps each cell's place in it: its parent,
//! its weight and the sum of its children's, so that it finds a share on the
//! way up from the cell, at most [`DEPTH`] steps. The caller tells it which
//! cells changed; those whose shares that changes follow from the tree.

use super::*;

/// The share that each unit of a root's weight, or of a root's child's, is
/// ([`Fair::share`]): a parent of so many children that all their weights
/// are the greatest leaves their sum far from 64 bits.
pub(super) const UNIT: u64 = 1 << 24;

/// One node of a tree of cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    /// Its identifier.
    pub key: u32,
    /// Its parent's; `None` for a domain's root.
    pub parent: Option<u32>,
    pub domain: u32,
    /// Its CPU weight (1 to 10,000).
    pub weight: u32,
    /// Its CPU cap, in nanoseconds of CPU time per [`PERIOD_NS`].
    pub cap_ns: Option<u64>,
}

/// The caller's tree, as it is after a change.
pub trait Forest {
    /// The node of cell `key`, if it is there.
    fn node(&self, key: u32) -> Option<Node>;

    /// The cell after `at` in the subtree of `top`, which goes from `top`
    /// over all of it, each parent before its children.
    fn after(&self, top: u32, at: u32) -> Option<u32>;

    /// The subtree of `top`, itself first; nothing if it is not there.
    fn below(&self, top: u32) -> impl Iterator<Item = Node> + Clone {
        let next = move |n: &Node| self.node(self.after(top, n.key)?);
        core::iter::successors(self.node(top), next)
    }
}

/// What changed in a tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    /// This cell came, or moved with all below it.
    Placed(u32),
    /// A child of this cell left it.
    Left(u32),
    /// This root has another weight.
    Weighs(u32),
}

/// Whether a member takes from round robin what its weight gives it: a root
/// of the default weight without a cap.
pub(super) fn is_even(m: &Member) -> bool {
    m.up == NOWHERE && m.weight == DEFAULT_WEIGHT && !m.limited
}

impl Fair {
    /// Whether every cell would get the same from round robin.
    pub fn is_even(&self) -> bool {
        self.uneven == 0
    }

    /// How many nodes have a cap.
    pub fn caps(&self) -> usize {
        self.caps.len()
    }

    /// The cells `told` changed in `tree`, each made known and given its
    /// share, with the domains and caps that go with them; and so are those
    /// whose shares follow from them. Of the memory [`room`](Self::room) and
    /// [`room_below`](Self::room_below) took: a cell that comes takes one of
    /// `lists`. [`Scheduler::unhold`] follows.
    ///
    /// [`Scheduler::unhold`]: crate::Scheduler::unhold
    pub fn tell(
        &mut self,
        tree: &impl Forest,
        told: impl Iterator<Item = Told> + Clone,
        lists: &mut Vec<Vec<u32>>,
        now: u64,
    ) {
        for t in told.clone() {
            match t {
                Told::Placed(top) => {
                    tree.below(top).for_each(|n| self.meet(&n, lists));
                    self.each(tree.below(top), Self::link);
                }
                Told::Weighs(root) => self.each(tree.node(root).into_iter(), Self::link),
                Told::Left(_) => {}
            }
        }
        // Below one parent, copies change the same shares.
        let mut last = None;
        for t in told.clone() {
            let parent = |key| tree.node(key).and_then(|n: Node| n.parent);
            let (Told::Placed(key) | Told::Left(key) | Told::Weighs(key)) = t;
            let top = match (t, parent(key)) {
                // A root's children go by their own weights, not its.
                (Told::Placed(_), Some(p)) if parent(p).is_some() => Some(p),
                (Told::Placed(_), _) | (Told::Left(_), Some(_)) => Some(key),
                (Told::Left(_), None) => None,
                (Told::Weighs(_), _) => {
                    self.each(tree.node(key).into_iter(), Self::place);
                    None
                }
            };
            if let Some(top) = top.filter(|&top| last != Some(top)) {
                self.each(tree.below(top), Self::place);
                last = Some(top);
            }
        }
        // After the cells: those that left a stop note the end it had.
        for t in told {
            if let Told::Placed(top) = t {
                self.limit(tree.below(top), now);
            }
        }
    }

    /// [`tell`](Self::tell) of a whole tree, `nodes`, whatever changed:
    /// what is not in it any more is forgotten.
    pub fn tell_all(
        &mut self,
        nodes: impl Iterator<Item = Node> + Clone,
        is_there: impl Fn(u32) -> bool,
        lists: &mut Vec<Vec<u32>>,
        now: u64,
    ) {
        // What is gone counts in no share, but is forgotten last: a domain
        // it leaves empty stays for cells that come to it now.
        for at in 0..self.cells.ids.len() {
            let (key, i) = self.cells.ids[at];
            if !is_there(key) {
                self.set_link(i as usize, NOWHERE, self.cells[i as usize].weight);
            }
        }
        nodes.clone().for_each(|n| self.meet(&n, lists));
        self.each(nodes.clone(), Self::link);
        self.each(nodes.clone(), Self::place);
        self.limit(nodes, now);
        self.retain(is_there);
    }

    /// Room in the lists of capped nodes of the cells `keys` for `caps` more
    /// ([`Fair::room`]).
    pub fn room_below(&mut self, room: &mut Room, keys: impl Iterator<Item = u32>, caps: usize) {
        for key in keys {
            if let Some(i) = self.cells.at(key) {
                room.vec(&mut self.cells[i].capped, caps.min(DEPTH));
            }
        }
    }

    /// Cell `key` left the tree, its children before it or already told.
    /// Takes no memory; [`Scheduler::unhold`] follows.
    ///
    /// [`Scheduler::unhold`]: crate::Scheduler::unhold
    pub fn gone(&mut self, key: u32) {
        if let Some(i) = self.cells.remove(key) {
            self.forget(i);
            self.drop_empty(self.cells[i].dom as usize);
        }
        self.set_cap(key, None, 0);
    }

    /// Cell `key`, which goes, is no child any more: its parent's others may
    /// be told their shares, and it be [`gone`](Self::gone) after.
    pub fn unlink(&mut self, key: u32) {
        if let Some(i) = self.cells.at(key) {
            self.set_link(i, NOWHERE, self.cells[i].weight);
        }
    }

    /// Forgets the cells that are not in a tree of `nodes` any more, and
    /// their caps, without memory for what else changed: the others keep
    /// their shares, domains and caps until they are told.
    pub fn keep(&mut self, nodes: impl Iterator<Item = Node>, is_there: impl Fn(u32) -> bool) {
        for n in nodes {
            if let Some(i) = self.cells.at(n.key) {
                let up = n.parent.and_then(|p| self.cells.at(p));
                self.set_link(i, up.map_or(NOWHERE, |p| p as u32), n.weight.max(1));
            }
        }
        self.retain(is_there);
    }

    /// Whether cell `key` is known.
    pub fn knows(&self, key: u32) -> bool {
        self.cells.at(key).is_some()
    }

    /// Cell `old`, neither queued nor running, is now `new`, with its cap and
    /// what that owes (design D3 of `owe-cap-overrun`), and starts as a cell
    /// that comes does. `tree` has it as `new`. Takes no memory.
    pub fn rekey(&mut self, tree: &impl Forest, old: u32, new: u32) {
        self.rekey_cap(old, new);
        let Some(i) = self.cells.rekey(old, new) else {
            return;
        };
        let (on, dom) = (self.cells[i].on, self.cells[i].dom as usize);
        let queued = self.cells[i].is_queued();
        self.shift(i, on, NOWHERE);
        let m = &mut self.cells[i];
        (m.key, m.home, m.on, m.runs) = (new, NOWHERE, NOWHERE, NOWHERE);
        m.account = Account::new(m.account.share);
        self.mix(dom, queued);
        if self.cells[i].limited {
            for n in tree.below(new) {
                let capped = self.cells.at(n.key).map(|i| &mut self.cells[i].capped);
                let nodes = capped.into_iter().flatten();
                nodes.filter(|node| **node == old).for_each(|n| *n = new);
            }
        }
    }

    /// The cap of node `old` is that of `new`.
    pub(super) fn rekey_cap(&mut self, old: u32, new: u32) {
        let at = |f: &Self, node| f.caps.binary_search_by_key(&node, |c| c.node);
        if let Ok(from) = at(self, old) {
            let cap = Cap {
                node: new,
                ..self.caps.remove(from)
            };
            let to = at(self, new).unwrap_or_else(|to| to);
            self.caps.insert(to, cap);
        }
    }

    /// The domain at `d` goes if it has no cell left.
    fn drop_empty(&mut self, d: usize) {
        if self.domains[d].cells == 0 {
            self.domains.remove(self.domains[d].id);
            self.change(d); // its place is free then
        }
    }

    /// Knows the cell of `n`.
    fn meet(&mut self, n: &Node, lists: &mut Vec<Vec<u32>>) {
        if self.cells.at(n.key).is_none() {
            let d = self.domain_at(n.domain);
            self.know(n.key, d, 1, lists.pop().unwrap_or_default());
        }
    }

    /// Known cell `key` of a subtree that moved has what its place in `tree`
    /// gives it, told alone: the top first, then each of those below, which
    /// stand still until they are. [`room`](Self::room) took what the top's
    /// domain needs. [`Scheduler::unhold`] follows.
    ///
    /// [`Scheduler::unhold`]: crate::Scheduler::unhold
    pub fn moved(&mut self, tree: &impl Forest, key: u32, now: u64) {
        if self.knows(key) {
            let node = tree.node(key);
            self.each(node.into_iter(), Self::link);
            self.each(node.into_iter(), Self::place);
            self.limit(node.into_iter(), now);
        }
    }

    /// Runs `f` on each known cell of `nodes`, with its place: found with no
    /// search if they come in the order of their identifiers.
    fn each(&mut self, nodes: impl Iterator<Item = Node>, f: impl Fn(&mut Self, usize, &Node)) {
        let mut next = 0;
        for n in nodes {
            let ids = &self.cells.ids;
            let at = match ids.get(next) {
                Some(e) if e.0 == n.key => next,
                _ => match ids.binary_search_by_key(&n.key, |e| e.0) {
                    Ok(at) => at,
                    Err(_) => continue,
                },
            };
            next = at + 1;
            f(self, ids[at].1 as usize, &n);
        }
    }

    /// The place in the tree of the known cell at `i` and its parent.
    fn link(&mut self, i: usize, n: &Node) {
        let had = self.cells[i].up as usize;
        let up = n.parent.and_then(|p| match self.cells.places.get(had) {
            Some(m) if m.key == p => Some(had),
            _ => self.cells.at(p),
        });
        let was = is_even(&self.cells[i]);
        self.cells[i].limited = n.cap_ns.is_some();
        self.uneven = self.uneven + usize::from(was) - usize::from(is_even(&self.cells[i]));
        self.set_link(i, up.map_or(NOWHERE, |p| p as u32), n.weight.max(1));
        if n.parent.is_none() {
            self.set_domain(n.domain, n.weight);
        }
    }

    pub(super) fn set_link(&mut self, i: usize, up: u32, weight: u32) {
        let m = &mut self.cells[i];
        let was = is_even(m);
        let (from, had) = (m.up, m.weight);
        (m.up, m.weight) = (up, weight);
        self.uneven = self.uneven + usize::from(was) - usize::from(is_even(m));
        if from != NOWHERE {
            self.cells[from as usize].below -= had;
        }
        if up != NOWHERE {
            self.cells[up as usize].below += weight;
        }
    }

    /// Gives the known cell at `i` the domain, share and capped nodes of its
    /// place.
    fn place(&mut self, i: usize, n: &Node) {
        let (mut nodes, mut caps) = ([0; DEPTH], 0);
        let share = self.share(i, |node| {
            nodes[caps] = node;
            caps += 1;
        });
        debug_assert!(caps <= self.cells[i].capped.capacity(), "room taken");
        self.set_capped(i, &nodes[..caps]);
        let from = self.cells[i].dom as usize;
        if self.domains[from].id == n.domain {
            return self.set_share(i, share);
        }
        let d = self.domain_at(n.domain);
        self.change_domain(i, d, share);
        self.drop_empty(from);
    }

    /// The share of its domain's CPU time of the cell at `i`, beside those
    /// of the domain's other cells (at least 1): its weight in [`UNIT`]s for
    /// the root and its children; below, its part of what is its parent's
    /// subtree's. So a child that comes to a root, or leaves it, changes no
    /// other's share. A node's part is shared by the node itself and its
    /// children, in proportion to their weights: a root of weight 100 with
    /// two children of weight 100 runs a third of its domain's time, as each
    /// child does. `capped` hears of the capped nodes its CPU time counts
    /// against: itself and its ancestors that have a cap, nearest first.
    fn share(&self, i: usize, mut capped: impl FnMut(u32)) -> u64 {
        // The path from `i` up to the root (bounded: no cycle loops).
        let mut path = [&self.cells[i]; DEPTH];
        let mut n = 1;
        while n < DEPTH && path[n - 1].up != NOWHERE {
            path[n] = &self.cells[path[n - 1].up as usize];
            n += 1;
        }
        let path = &path[..n];
        for m in path.iter().filter(|m| m.limited) {
            capped(m.key);
        }
        let weight = |m: &Member| u128::from(m.weight);
        let all = |m: &Member| weight(m) + u128::from(m.below);
        // What a child of the root and all below it have, then each on the
        // way down to `i`.
        let mut part = u128::from(UNIT) * weight(path[n.max(2) - 2]);
        for pair in path[..n - 1].windows(2).rev() {
            part = part * weight(pair[0]) / all(pair[1]);
        }
        let share = match n {
            1 => part, // the root's own
            _ => part * weight(path[0]) / all(path[0]),
        };
        (share as u64).max(1)
    }

    /// Sets or removes the caps of `nodes`.
    fn limit(&mut self, nodes: impl Iterator<Item = Node> + Clone, now: u64) {
        if self.caps.is_empty() && nodes.clone().all(|n| n.cap_ns.is_none()) {
            return;
        }
        for n in nodes {
            self.set_cap(n.key, n.cap_ns, now);
        }
    }

    /// Whether what it keeps is what `nodes`, a whole tree, gives: `Err`
    /// with a cell that differs. Looks at every node for each one.
    #[cfg(any(test, feature = "ktest"))]
    pub fn check(&self, nodes: &(impl Iterator<Item = Node> + Clone)) -> Result<(), u32> {
        let at = |key: u32| nodes.clone().find(|n| n.key == key);
        let below = |key: u32| {
            let children = nodes.clone().filter(|n| n.parent == Some(key));
            children.map(|n| u128::from(n.weight)).sum::<u128>()
        };
        // What a node and all below it have.
        fn all(n: &Node, at: &dyn Fn(u32) -> Option<Node>, below: &dyn Fn(u32) -> u128) -> u128 {
            let weight = u128::from(n.weight);
            match n.parent.and_then(at) {
                None => unreachable!("asked of no root"),
                Some(p) if p.parent.is_none() => weight * u128::from(UNIT),
                Some(p) => all(&p, at, below) * weight / (u128::from(p.weight) + below(p.key)),
            }
        }
        for n in nodes.clone() {
            let weight = u128::from(n.weight);
            let share = match n.parent {
                None => weight * u128::from(UNIT),
                Some(_) => all(&n, &at, &below) * weight / (weight + below(n.key)),
            };
            let up = core::iter::successors(Some(n), |n| at(n.parent?));
            let capped = up.clone().filter(|n| n.cap_ns.is_some()).map(|n| n.key);
            let root = up.last().expect("itself");
            let Some(m) = self.cell(n.key) else {
                return Err(n.key);
            };
            let dom = &self.domains[m.dom as usize];
            let cap = self.caps.binary_search_by_key(&n.key, |c| c.node).ok();
            let same = u128::from(m.account.share) == share.max(1)
                && (dom.id, dom.weight) == (n.domain, u64::from(root.weight) * PARTS)
                && m.capped.iter().copied().eq(capped)
                && cap.map(|c| self.caps[c].budget) == n.cap_ns;
            if !same {
                return Err(n.key);
            }
        }
        let is_there = |key: u32| at(key).is_some();
        let old = (self.cells.ids.iter().map(|e| e.0)).chain(self.caps.iter().map(|c| c.node));
        let uneven =
            |n: &Node| n.parent.is_some() || n.weight != DEFAULT_WEIGHT || n.cap_ns.is_some();
        match old.into_iter().find(|&key| !is_there(key)) {
            Some(key) => Err(key),
            None if self.uneven != nodes.clone().filter(uneven).count() => Err(NOWHERE),
            None => Ok(()),
        }
    }
}
