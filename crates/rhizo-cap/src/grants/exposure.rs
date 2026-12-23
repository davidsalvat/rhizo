//! The exposure check of design D8 (`add-cell-hierarchy`), bounded by
//! design D10 of `park-idle-cells`: walks enter only subtrees with handle
//! ends (P1), walkers that share their ancestors and ceiling walk once
//! (P3), policies are deduplicated by content (P4), each object's holders
//! are expanded once per walk, and the work of one hold of the kernel's
//! lock is bounded (P2). Every step the check takes is charged before or
//! as it is taken: a test build counts the steps, and the tests hold them
//! to a few per unit charged.

use super::{FROM_CELL, Grants, Rec, TO_CELL};
use crate::tree::Shape;
use crate::{Egress, Error, HOST, Object, Rights, reserve};
use alloc::vec::Vec;
use core::cell::RefCell;

/// The work the exposure checks of one hold of the kernel's lock may do
/// (design D10, P2): units of node lookups, steps to a sibling, grant
/// records looked at, marks and comparisons of policies. A tree of
/// managers six deep takes 76,000 at 1,000 cells; at 77 ns a unit on a
/// loaded host, the bound is 7.7 ms (decided by the coordinator).
pub const CHECK_WORK_MAX: u32 = 100_000;

/// The cells a walk keeps in a sorted array before it takes one mark per
/// node instead (design D9 of `park-idle-cells`).
const FEW: usize = 64;

#[cfg(test)]
std::thread_local! {
    static STEPS: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
}

/// Test builds: counts `n` steps of real work (a record or child looked
/// at, a comparison, an element shifted), which the tests compare with
/// the units charged.
#[inline(always)]
fn step(n: u64) {
    #[cfg(test)]
    STEPS.with(|s| s.set(s.get() + n));
    #[cfg(not(test))]
    let _ = n;
}

/// Test builds: the steps counted since the last call.
#[cfg(test)]
pub(crate) fn steps() -> u64 {
    STEPS.with(|s| s.replace(0))
}

/// The rules of a policy.
fn rules(e: &Egress) -> u32 {
    match e {
        Egress::Rules(r) => r.len() as u32,
        _ => 0,
    }
}

/// The work of `a.within(b)`: each rule of `a` against each of `b`.
fn within_cost(a: &Egress, b: &Egress) -> u32 {
    1 + rules(a) * rules(b)
}

/// Whether `a` is within `b`, charged first.
fn within(grants: &Grants, a: &Egress, b: &Egress) -> Result<bool, Error> {
    let cost = within_cost(a, b);
    grants.spend(cost)?;
    step(u64::from(cost));
    Ok(a.within(b))
}

/// A policy's identity without its contents: its kind and, for rules,
/// the address of their list.
fn address(e: &Egress) -> (u8, usize) {
    match e {
        Egress::None => (0, 0),
        Egress::Rules(r) => (1, r.as_ptr() as usize),
        Egress::Full => (2, 0),
    }
}

/// The comparisons a sort of `n` items makes at most, rounded up:
/// `n (1 + log2 n)`.
fn sort_cost(n: usize) -> u32 {
    let n = n as u32;
    n.saturating_mul(1 + (u32::BITS - n.leading_zeros()))
}

/// Sorts `items` by `key`, charged before by [`sort_cost`] times `each`.
fn sort_by<T, K: Ord>(
    grants: &Grants,
    items: &mut [T],
    each: u32,
    key: impl Fn(&T) -> K,
) -> Result<(), Error> {
    grants.spend(sort_cost(items.len()).saturating_mul(each))?;
    items.sort_unstable_by(|a, b| {
        step(u64::from(each));
        key(a).cmp(&key(b))
    });
    Ok(())
}

/// Lists one at most this long are kept unsorted, each new one compared
/// with all: a few policies cost a few comparisons each.
const FEW_POLICIES: usize = 8;

/// `policies` each once by content, sorted (D10, P4). A few kept apart by
/// address as they come, a unit a comparison; past [`FEW_POLICIES`],
/// sorted by address with the charge made first. Then what is left is
/// sorted by content, charged first at the longest list's cost a
/// comparison.
fn distinct<'e>(grants: &Grants, policies: &mut Vec<&'e Egress>) -> Result<(), Error> {
    let mut kept = 0;
    for i in 0..policies.len() {
        let a = address(policies[i]);
        grants.spend(kept as u32 + 1)?;
        step(kept as u64 + 1);
        if policies[..kept].iter().any(|e| address(e) == a) {
            continue;
        }
        if kept == FEW_POLICIES {
            kept = policies.len();
            sort_by(grants, policies, 1, |e| address(e))?;
            policies.dedup_by_key(|e| address(e));
            break;
        }
        policies.swap(kept, i);
        kept += 1;
    }
    policies.truncate(kept.min(policies.len()));
    let longest = policies.iter().map(|e| rules(e)).max().unwrap_or(0);
    sort_by(grants, policies, 1 + longest, |e| *e)?;
    policies.dedup();
    Ok(())
}

/// A sorted set of cells, on the stack while it holds a few.
struct Cells {
    few: [u32; FEW],
    len: usize,
}

impl Cells {
    fn new() -> Self {
        Self {
            few: [0; FEW],
            len: 0,
        }
    }

    /// Adds `x`, or `false` if the set is full.
    fn insert(&mut self, x: u32) -> bool {
        let Err(at) = self.few[..self.len].binary_search(&x) else {
            return true;
        };
        if self.len == FEW {
            return false;
        }
        step((self.len - at) as u64);
        self.few.copy_within(at..self.len, at + 1);
        self.few[at] = x;
        self.len += 1;
        true
    }

    fn contains(&self, x: u32) -> bool {
        self.few[..self.len].binary_search(&x).is_ok()
    }
}

/// The flow edges of design D8: the tree's, the table's through its
/// indices, and `extra`, grants about to be added.
struct Flows<'g, S> {
    tree: S,
    grants: &'g Grants,
    extra: &'g [Rec],
    /// `extra`'s places sorted by holder, and by object.
    extra_held: Vec<u32>,
    extra_on: Vec<u32>,
    /// The cells about to have a handle end below them, which `ends` does
    /// not count yet, sorted: ancestors or self of what `extra` names (D10,
    /// point 2). A moved subtree's new ancestors need none: what one would
    /// reach through the subtree, a cell of the subtree with a handle end
    /// reaches too, and its ceiling is within theirs.
    pending: Vec<u32>,
    /// One mark per node of the tree, by its place, for the cells a walk
    /// past `FEW` reached: allocated by the first such walk, clear
    /// between walks.
    seen: RefCell<Vec<u64>>,
    /// One mark per object of the table, by the place of its first grant
    /// in `by_object`, for the objects whose holders this walk expanded
    /// (D10, point 1), and those places, to clear them.
    expanded: RefCell<(Vec<u64>, Vec<usize>)>,
}

impl<'g, 't, S: Shape<'t>> Flows<'g, S> {
    fn new(tree: S, grants: &'g Grants, extra: &'g [Rec]) -> Result<Self, Error> {
        let n = extra.len();
        let mut extra_held: Vec<u32> = Vec::new();
        let mut extra_on: Vec<u32> = Vec::new();
        let mut pending: Vec<u32> = Vec::new();
        if n != 0 {
            reserve(&mut extra_held, n)?;
            reserve(&mut extra_on, n)?;
            extra_held.extend(0..n as u32);
            extra_on.extend(0..n as u32);
            sort_by(grants, &mut extra_held, 1, |&i| extra[i as usize].holder)?;
            sort_by(grants, &mut extra_on, 1, |&i| extra[i as usize].object)?;
            // Each record's cells and their ancestors, then each once.
            let depth = crate::limits::DEPTH_MAX as usize + 1;
            reserve(&mut pending, 2 * n * depth)?;
            for r in extra {
                let cell = match r.object {
                    Object::Cell(y) => y,
                    _ => HOST,
                };
                for mut x in [r.holder, cell] {
                    while x != HOST {
                        grants.spend(1)?;
                        step(1);
                        pending.push(x);
                        x = tree.parent(x);
                    }
                }
            }
            sort_by(grants, &mut pending, 1, |&x| x)?;
            pending.dedup();
        }
        Ok(Self {
            tree,
            grants,
            extra,
            extra_held,
            extra_on,
            pending,
            seen: RefCell::new(Vec::new()),
            expanded: RefCell::new((Vec::new(), Vec::new())),
        })
    }

    /// Whether a handle end is in `x`'s subtree, or is about to be.
    fn has_ends(&self, x: u32) -> Result<bool, Error> {
        self.grants.spend(1)?;
        step(1);
        Ok(self.grants.ends_of(x) != 0 || self.pending.binary_search(&x).is_ok())
    }

    /// The records `cell` holds, the table's then `extra`'s.
    fn held(&self, cell: u32) -> impl Iterator<Item = Rec> + '_ {
        let from = self
            .extra_held
            .partition_point(|&i| self.extra[i as usize].holder < cell);
        let extra = self.extra_held[from..]
            .iter()
            .map(|&i| self.extra[i as usize])
            .take_while(move |r| r.holder == cell);
        let held = self.grants.held_by(cell).map(|(_, g)| Rec::of(g));
        held.chain(extra)
    }

    /// The records on `object`, the table's then `extra`'s.
    fn on(&self, object: Object) -> impl Iterator<Item = Rec> + '_ {
        let from = self
            .extra_on
            .partition_point(|&i| self.extra[i as usize].object < object);
        let extra = self.extra_on[from..]
            .iter()
            .map(|&i| self.extra[i as usize])
            .take_while(move |r| r.object == object);
        let on = self.grants.on(object).map(|(_, g)| Rec::of(g));
        on.chain(extra)
    }

    /// Each record of `records`, a unit each, looked at by `f` whether it
    /// follows it or not (D10, P2).
    fn each(
        &self,
        records: impl Iterator<Item = Rec>,
        f: &mut dyn FnMut(Rec) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for r in records {
            self.grants.spend(1)?;
            step(1);
            f(r)?;
        }
        Ok(())
    }

    /// Whether this walk expands `object`'s holders now: the first time
    /// only, as each expansion reaches all of them. An object of two
    /// grants or fewer in the table is expanded each time, without a mark.
    fn expand(&self, object: Object) -> Result<bool, Error> {
        let index = &self.grants.by_object;
        self.grants.spend(1)?;
        step(1);
        let at = index.partition_point(|e| e.0 < object);
        if index.get(at + 2).is_none_or(|e| e.0 != object) {
            return Ok(true);
        }
        let mut expanded = self.expanded.borrow_mut();
        let (marks, set) = &mut *expanded;
        if marks.is_empty() {
            let words = index.len().div_ceil(64);
            reserve(marks, words)?;
            marks.resize(words, 0);
        }
        let (word, bit) = (at / 64, 1 << (at % 64));
        if marks[word] & bit != 0 {
            return Ok(false);
        }
        reserve(set, 1)?;
        marks[word] |= bit;
        set.push(at);
        Ok(true)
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
        let holders = |object, f: &mut dyn FnMut(u32) -> Result<(), Error>| {
            self.each(self.on(object), &mut |s| f(s.holder))
        };
        self.each(self.held(x), &mut |r| {
            match r.object {
                Object::Endpoint(e) => {
                    if self.expand(r.object)? {
                        holders(r.object, f)?;
                    }
                    let peer = Object::Endpoint(e ^ 1);
                    if (!directed || r.rights.any(Rights::SEND)) && self.expand(peer)? {
                        holders(peer, f)?;
                    }
                }
                Object::Cell(y) if r.rights.any(to) => f(y)?,
                Object::Cell(_) => {}
                Object::Accel(_) => {
                    if self.expand(r.object)? {
                        holders(r.object, f)?;
                    }
                }
                // A view's writers reach its readers (D8, D11).
                Object::View(_) => {
                    let writes = r.rights.any(Rights::WRITE);
                    if (!directed || writes) && self.expand(r.object)? {
                        self.each(self.on(r.object), &mut |s| {
                            if !directed || s.rights.any(Rights::READ) {
                                f(s.holder)?;
                            }
                            Ok(())
                        })?;
                    }
                }
            }
            Ok(())
        })?;
        self.each(self.on(Object::Cell(x)), &mut |r| {
            if r.rights.any(from) {
                f(r.holder)?;
            }
            Ok(())
        })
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
        let mut marks = self.seen.borrow_mut();
        // A few cells reached are kept sorted; past `FEW`, one mark per
        // node by its place, so the walk stays linear in what it reaches.
        let mut few = Cells::new();
        let mut many = false;
        let mut order = Vec::new();
        let grants = self.grants;
        let mut visit = |order: &mut Vec<u32>, y: u32| -> Result<(), Error> {
            grants.spend(1)?;
            step(1 + ancestors.len() as u64);
            if ancestors.contains(&y) {
                return Ok(());
            }
            if !many {
                if few.contains(y) {
                    return Ok(());
                }
                reserve(order, 1)?;
                if few.insert(y) {
                    order.push(y);
                    return Ok(());
                }
                // Past `FEW`: mark every cell reached so far.
                if marks.is_empty() {
                    let words = self.tree.places().div_ceil(64);
                    reserve(&mut marks, words)?;
                    marks.resize(words, 0);
                }
                step(order.len() as u64);
                for &x in order.iter() {
                    let at = self.tree.place(x);
                    marks[at / 64] |= 1 << (at % 64);
                }
                many = true;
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
        // Cleared for the next walk, at the cost of this one (each cleared
        // was charged when set), even when it stopped early.
        if many {
            for &y in &order {
                let at = self.tree.place(y);
                marks[at / 64] &= !(1 << (at % 64));
            }
        }
        let mut expanded = self.expanded.borrow_mut();
        let (objects, set) = &mut *expanded;
        for at in set.drain(..) {
            objects[at / 64] &= !(1 << (at % 64));
        }
        walked.map(|()| order)
    }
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
    distinct(grants, &mut policies)?;
    let mut walkers: Vec<(u32, &Egress, u32)> = Vec::new();
    for &c in &near {
        let ceiling = tree.ceiling(c);
        // With no handle end below it, a cell reaches its subtree only,
        // whose egress is within its own (lemma 1).
        if !flows.has_ends(c)? {
            if !within(grants, tree.egress(c), ceiling)? {
                return Err(Error::Denied);
            }
            continue;
        }
        let mut holds = true;
        for e in &policies {
            if !within(grants, e, ceiling)? {
                holds = false;
                break;
            }
        }
        if !holds {
            reserve(&mut walkers, 1)?;
            walkers.push((tree.parent(c), ceiling, c));
        }
    }
    // Walkers grouped by parent and by ceiling's content: the ceilings
    // each once by content (as the policies), then each walker's place
    // among them found by a search charged before.
    let mut ceilings: Vec<&Egress> = Vec::new();
    reserve(&mut ceilings, walkers.len())?;
    ceilings.extend(walkers.iter().map(|w| w.1));
    distinct(grants, &mut ceilings)?;
    let longest = ceilings.iter().map(|e| rules(e)).max().unwrap_or(0);
    let search = match ceilings.len() {
        n if n <= FEW_POLICIES => n as u32,
        n => sort_cost(n) / n as u32,
    };
    let mut classed: Vec<(u32, u32, u32)> = Vec::new();
    reserve(&mut classed, walkers.len())?;
    for &(parent, ceiling, c) in &walkers {
        grants.spend(search.saturating_mul(1 + longest))?;
        step(u64::from(search));
        let class = match ceilings.len() <= FEW_POLICIES {
            true => ceilings.iter().position(|e| *e == ceiling),
            false => ceilings.binary_search(&ceiling).ok(),
        };
        classed.push((parent, class.expect("a ceiling listed") as u32, c));
    }
    // Often in order already (siblings found together): checked first.
    grants.spend(classed.len() as u32)?;
    step(classed.len() as u64);
    if !classed.is_sorted_by_key(|w| (w.0, w.1)) {
        sort_by(grants, &mut classed, 1, |w| (w.0, w.1))?;
    }
    let mut group = Vec::new();
    for same in classed.chunk_by(|a, b| a.0 == b.0 && a.1 == b.1) {
        group.clear();
        reserve(&mut group, same.len())?;
        group.extend(same.iter().map(|w| w.2));
        let ceiling = ceilings[same[0].1 as usize];
        for r in flows.reach(&group, Some(group[0]))? {
            if !within(grants, tree.egress(r), ceiling)? {
                return Err(Error::Denied);
            }
        }
    }
    Ok(())
}
