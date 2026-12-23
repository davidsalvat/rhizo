//! The exposure check of design D8 (`add-cell-hierarchy`), bounded by
//! design D10 of `park-idle-cells`: walks enter only subtrees with handle
//! ends (P1), walkers that share their ancestors and ceiling walk once
//! (P3), policies are deduplicated by content (P4), each object's holders
//! are expanded once per walk, and the work of one hold of the kernel's
//! lock is bounded (P2).

use super::{FROM_CELL, Grants, Rec, TO_CELL, under};
use crate::tree::Shape;
use crate::{Egress, Error, HOST, Object, Rights, reserve};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

/// The work the exposure checks of one hold of the kernel's lock may do
/// (design D10, P2): units of node lookups, steps to a sibling, grant
/// records looked at, marks and comparisons of policies. A tree of
/// managers six deep takes 76,000 at 1,000 cells; at 77 ns a unit on a
/// loaded host, the bound is 7.7 ms (decided by the coordinator).
pub const CHECK_WORK_MAX: u32 = 100_000;

/// The cells a walk keeps in a sorted array before it takes one mark per
/// node instead (design D9 of `park-idle-cells`).
const FEW: usize = 64;

/// A sorted set of cells, on the stack while it holds a few.
struct Cells {
    few: [u32; FEW],
    len: usize,
    more: Vec<u32>,
}

impl Cells {
    fn new() -> Self {
        Self {
            few: [0; FEW],
            len: 0,
            more: Vec::new(),
        }
    }

    fn insert(&mut self, x: u32) -> Result<(), Error> {
        if self.more.is_empty() {
            let Err(at) = self.few[..self.len].binary_search(&x) else {
                return Ok(());
            };
            if self.len < FEW {
                self.few.copy_within(at..self.len, at + 1);
                self.few[at] = x;
                self.len += 1;
                return Ok(());
            }
            reserve(&mut self.more, FEW + 1)?;
            self.more.extend_from_slice(&self.few);
        }
        if let Err(at) = self.more.binary_search(&x) {
            reserve(&mut self.more, 1)?;
            self.more.insert(at, x);
        }
        Ok(())
    }

    fn contains(&self, x: u32) -> bool {
        match self.more.is_empty() {
            true => self.few[..self.len].binary_search(&x).is_ok(),
            false => self.more.binary_search(&x).is_ok(),
        }
    }
}

/// The flow edges of design D8: the tree's, the table's through its
/// indices, and `extra`, grants about to be added.
struct Flows<'g, S> {
    tree: S,
    grants: &'g Grants,
    extra: &'g [Rec],
    /// The cells about to have a handle end below them, which `ends` does
    /// not count yet: ancestors or self of what `extra` names (D10, point
    /// 2). A moved subtree's new ancestors need none: what one would reach
    /// through the subtree, a cell of the subtree with a handle end reaches
    /// too, and its ceiling is within theirs.
    pending: Cells,
    /// One mark per node of the tree, by its place, for the cells a walk
    /// past `FEW` reached: allocated by the first such walk, clear
    /// between walks.
    seen: RefCell<Vec<u64>>,
    /// The objects whose holders this walk expanded, sorted (D10, point 1).
    expanded: RefCell<Vec<Object>>,
}

impl<'g, 't, S: Shape<'t>> Flows<'g, S> {
    fn new(tree: S, grants: &'g Grants, extra: &'g [Rec]) -> Result<Self, Error> {
        let mut flows = Self {
            tree,
            grants,
            extra,
            pending: Cells::new(),
            seen: RefCell::new(Vec::new()),
            expanded: RefCell::new(Vec::new()),
        };
        for r in extra {
            flows.pend(r.holder)?;
            if let Object::Cell(y) = r.object {
                flows.pend(y)?;
            }
        }
        Ok(flows)
    }

    /// Takes `x` and its ancestors as having handle ends below them.
    fn pend(&mut self, mut x: u32) -> Result<(), Error> {
        while x != HOST && !self.pending.contains(x) {
            self.grants.spend(1)?;
            self.pending.insert(x)?;
            x = self.tree.parent(x);
        }
        Ok(())
    }

    /// Whether a handle end is in `x`'s subtree, or is about to be.
    fn has_ends(&self, x: u32) -> Result<bool, Error> {
        self.grants.spend(1)?;
        Ok(self.grants.ends_of(x) != 0 || self.pending.contains(x))
    }

    fn held(&self, cell: u32) -> impl Iterator<Item = Rec> + '_ {
        let extra = self.extra.iter().filter(move |r| r.holder == cell);
        let held = self.grants.held_by(cell).map(|(_, g)| Rec::of(g));
        held.chain(extra.copied())
    }

    fn on(&self, object: Object) -> impl Iterator<Item = Rec> + '_ {
        let extra = self.extra.iter().filter(move |r| r.object == object);
        let on = self.grants.on(object).map(|(_, g)| Rec::of(g));
        on.chain(extra.copied())
    }

    /// Whether this walk expands `object`'s holders now: the first time
    /// only, as each expansion reaches all of them. An object of two
    /// holders or fewer is expanded each time, without a mark.
    fn expand(&self, object: Object) -> Result<bool, Error> {
        if under(&self.grants.by_object, object).len() <= 2 {
            return Ok(true);
        }
        self.grants.spend(1)?;
        let mut expanded = self.expanded.borrow_mut();
        match expanded.binary_search(&object) {
            Ok(_) => Ok(false),
            Err(at) => {
                reserve(&mut expanded, 1)?;
                expanded.insert(at, object);
                Ok(true)
            }
        }
    }

    /// The cells information can flow to from `x` (`directed`), or that it
    /// shares an edge with either way, but no child whose subtree holds no
    /// handle end (D10, P1, lemma 2). Holders of one endpoint share its
    /// queue, so they are joined both ways; a sending holder reaches the
    /// peer's holders; holders of one accelerator are joined (D24).
    fn next(
        &self,
        x: u32,
        directed: bool,
        f: &mut dyn FnMut(u32) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (to, from) = match directed {
            true => (TO_CELL, FROM_CELL),
            false => (TO_CELL.union(FROM_CELL), TO_CELL.union(FROM_CELL)),
        };
        let parent = self.tree.parent(x);
        if parent != HOST {
            f(parent)?;
        }
        for c in self.tree.children(x) {
            if self.has_ends(c)? {
                f(c)?;
            }
        }
        for r in self.held(x) {
            self.grants.spend(1)?;
            match r.object {
                Object::Endpoint(e) => {
                    if self.expand(r.object)? {
                        for s in self.on(r.object) {
                            f(s.holder)?;
                        }
                    }
                    let peer = Object::Endpoint(e ^ 1);
                    if (!directed || r.rights.any(Rights::SEND)) && self.expand(peer)? {
                        for s in self.on(peer) {
                            f(s.holder)?;
                        }
                    }
                }
                Object::Cell(y) if r.rights.any(to) => f(y)?,
                Object::Cell(_) => {}
                Object::Accel(_) => {
                    if self.expand(r.object)? {
                        for s in self.on(r.object) {
                            f(s.holder)?;
                        }
                    }
                }
                // A view's writers reach its readers (D8, D11).
                Object::View(_) => {
                    let writes = r.rights.any(Rights::WRITE);
                    if (!directed || writes) && self.expand(r.object)? {
                        for s in self.on(r.object) {
                            if !directed || s.rights.any(Rights::READ) {
                                f(s.holder)?;
                            }
                        }
                    }
                }
            }
        }
        for r in self.on(Object::Cell(x)) {
            if r.rights.any(from) {
                f(r.holder)?;
            }
        }
        Ok(())
    }

    /// The cells reached from `starts`: along flow edges without entering
    /// an ancestor of `from` when given, along edges either way otherwise.
    fn reach(&self, starts: &[u32], from: Option<u32>) -> Result<Vec<u32>, Error> {
        let mut ancestors = [HOST; crate::limits::DEPTH_MAX as usize];
        let mut n = 0;
        if let Some(c) = from {
            let mut at = self.tree.parent(c);
            while at != HOST {
                ancestors[n] = at;
                n += 1;
                at = self.tree.parent(at);
            }
        }
        let ancestors = &ancestors[..n];
        self.expanded.borrow_mut().clear();
        let mut marks = self.seen.borrow_mut();
        // A few cells reached are kept sorted; past `FEW`, one mark per
        // node by its place, so the walk stays linear in what it reaches.
        let mut few = [0u32; FEW];
        let mut sorted = 0;
        let mut order = Vec::new();
        let grants = self.grants;
        let mut visit = |order: &mut Vec<u32>, y: u32| -> Result<(), Error> {
            grants.spend(1)?;
            if ancestors.contains(&y) {
                return Ok(());
            }
            if sorted <= FEW {
                let Err(at) = few[..sorted].binary_search(&y) else {
                    return Ok(());
                };
                reserve(order, 1)?;
                if sorted < FEW {
                    few.copy_within(at..sorted, at + 1);
                    few[at] = y;
                    sorted += 1;
                    order.push(y);
                    return Ok(());
                }
                // Past `FEW`: mark every cell reached so far.
                if marks.is_empty() {
                    let words = self.tree.places().div_ceil(64);
                    reserve(&mut marks, words)?;
                    marks.resize(words, 0);
                }
                for &x in order.iter() {
                    let at = self.tree.place(x);
                    marks[at / 64] |= 1 << (at % 64);
                }
                sorted = FEW + 1;
            }
            let at = self.tree.place(y);
            let (word, bit) = (at / 64, 1 << (at % 64));
            if marks[word] & bit == 0 {
                reserve(order, 1)?;
                marks[word] |= bit;
                order.push(y);
            }
            Ok(())
        };
        let mut walked = Ok(());
        for &s in starts {
            walked = walked.and_then(|()| visit(&mut order, s));
        }
        let mut i = 0;
        while walked.is_ok()
            && let Some(&x) = order.get(i)
        {
            walked = self.next(x, from.is_some(), &mut |y| visit(&mut order, y));
            i += 1;
        }
        // Cleared for the next walk, at the cost of this one, even when it
        // stopped early.
        if order.len() > FEW {
            for &y in &order {
                let at = self.tree.place(y);
                marks[at / 64] &= !(1 << (at % 64));
            }
        }
        walked.map(|()| order)
    }
}

/// The work of comparing two policies: one, and one per rule each holds.
fn weight(a: &Egress, b: &Egress) -> u32 {
    let rules = |e: &Egress| match e {
        Egress::Rules(r) => r.len() as u32,
        _ => 0,
    };
    1 + rules(a) + rules(b)
}

/// The exposure check (design D8) with the grants `extra` added, for
/// every cell that could reach one of `starts`: the cells it reaches along
/// flow edges, without entering one of its ancestors, have egress within
/// its ceiling. Only cells connected to `starts` can have a reach that
/// changed, so only they are checked; of those, only cells with a handle
/// end below them walk (lemma 1), once per parent and ceiling (lemma 3).
pub(super) fn exposed<'t>(
    grants: &Grants,
    tree: impl Shape<'t>,
    starts: &[u32],
    extra: &[Rec],
) -> Result<(), Error> {
    grants.begin_check();
    let flows = Flows::new(tree, grants, extra)?;
    let near = flows.reach(starts, None)?;
    // The policies the connected cells have, each once, by content: a cell
    // whose ceiling holds all of them needs no walk of its own.
    let mut policies: Vec<&Egress> = Vec::new();
    reserve(&mut policies, near.len())?;
    policies.extend(near.iter().map(|&c| tree.egress(c)));
    // Each comparison the sort makes is work, by the rules it may compare.
    let compared = Cell::new(0u32);
    policies.sort_unstable_by(|a, b| {
        compared.set(compared.get().saturating_add(weight(a, b)));
        a.cmp(b)
    });
    grants.spend(compared.get())?;
    policies.dedup();
    let mut walkers: Vec<(u32, &Egress, u32)> = Vec::new();
    for &c in &near {
        let ceiling = tree.ceiling(c);
        // With no handle end below it, a cell reaches its subtree only,
        // whose egress is within its own (lemma 1).
        if !flows.has_ends(c)? {
            grants.spend(weight(tree.egress(c), ceiling))?;
            if !tree.egress(c).within(ceiling) {
                return Err(Error::Denied);
            }
            continue;
        }
        let mut holds = true;
        for e in &policies {
            grants.spend(weight(e, ceiling))?;
            if !e.within(ceiling) {
                holds = false;
                break;
            }
        }
        if !holds {
            reserve(&mut walkers, 1)?;
            walkers.push((tree.parent(c), ceiling, c));
        }
    }
    compared.set(0);
    walkers.sort_unstable_by(|a, b| {
        compared.set(compared.get().saturating_add(weight(a.1, b.1)));
        (a.0, a.1).cmp(&(b.0, b.1))
    });
    grants.spend(compared.get())?;
    let mut group = Vec::new();
    for same in walkers.chunk_by(|a, b| a.0 == b.0 && a.1 == b.1) {
        group.clear();
        reserve(&mut group, same.len())?;
        group.extend(same.iter().map(|w| w.2));
        let ceiling = same[0].1;
        for r in flows.reach(&group, Some(group[0]))? {
            let egress = tree.egress(r);
            grants.spend(weight(egress, ceiling))?;
            if !egress.within(ceiling) {
                return Err(Error::Denied);
            }
        }
    }
    Ok(())
}
