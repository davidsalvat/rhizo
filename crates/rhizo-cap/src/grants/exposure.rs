//! The exposure check of design D8 (`add-cell-hierarchy`), bounded by
//! design D10 of `park-idle-cells`: walks enter only subtrees with handle
//! ends (P1), walkers that share their ancestors and ceiling walk once
//! (P3), policies are deduplicated by content (P4), each object's holders
//! are expanded once per walk, and the work of one hold of the kernel's
//! lock is bounded (P2). Every step the check takes is charged before or
//! as it is taken: a test build counts the steps, and the tests hold them
//! to a few per unit charged.

use super::{FROM_CELL, Grants, Rec, TO_CELL};
use crate::limits::DEPTH_MAX;
use crate::tree::Shape;
use crate::under;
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

/// The work of `a.within(b)`: each rule of `a` against each of `b`, or
/// each of `b` looked at for one that is as wide as `full`.
fn within_cost(a: &Egress, b: &Egress) -> u32 {
    let each = match a {
        Egress::Full => 1,
        a => rules(a),
    };
    1 + each * rules(b)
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
fn distinct(grants: &Grants, policies: &mut Vec<&Egress>) -> Result<(), Error> {
    // Often one list for all: a unit each to see it.
    if let Some((first, rest)) = policies.split_first() {
        grants.spend(policies.len() as u32)?;
        step(policies.len() as u64);
        if rest.iter().all(|e| address(e) == address(first)) {
            policies.truncate(1);
            return Ok(());
        }
    }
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

/// The cells whose egress a ceiling does not hold that a check keeps,
/// past which every group of that ceiling walks.
const FEW_OFFENDERS: usize = 8;

/// `extra` looked at in turn up to this many, through sorted indices past
/// it.
const FEW_EXTRA: usize = 4;

/// The cells of [`Flows::pending`]: on the stack while they are a few,
/// else sorted once all are in.
enum Pending {
    Few(Cells<16>),
    Many(Vec<u32>),
}

impl Pending {
    /// Adds `x`, with room made for `most` if it no longer fits the stack.
    fn insert(&mut self, x: u32, most: usize) -> Result<(), Error> {
        match self {
            Pending::Few(c) => {
                if !c.insert(x) {
                    let mut v = Vec::new();
                    reserve(&mut v, most)?;
                    v.extend_from_slice(&c.few[..c.len]);
                    v.push(x);
                    *self = Pending::Many(v);
                }
            }
            Pending::Many(v) => v.push(x),
        }
        Ok(())
    }

    /// Sorts what is past the stack, charged first.
    fn settle(&mut self, grants: &Grants) -> Result<(), Error> {
        if let Pending::Many(v) = self {
            sort_by(grants, v, 1, |&x| x)?;
            v.dedup();
        }
        Ok(())
    }

    fn contains(&self, x: u32) -> bool {
        match self {
            Pending::Few(c) => c.contains(x),
            Pending::Many(v) => v.binary_search(&x).is_ok(),
        }
    }
}

/// A sorted set of cells, on the stack while it holds a few.
struct Cells<const N: usize> {
    few: [u32; N],
    len: usize,
}

impl<const N: usize> Cells<N> {
    fn new() -> Self {
        Self {
            few: [0; N],
            len: 0,
        }
    }

    /// Adds `x`, or `false` if the set is full.
    fn insert(&mut self, x: u32) -> bool {
        let Err(at) = self.few[..self.len].binary_search(&x) else {
            return true;
        };
        if self.len == N {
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
    /// `extra`'s places sorted by holder, and by object; empty while
    /// `extra` holds [`N_EXTRA`] or fewer, which are looked at in turn.
    extra_held: Vec<u32>,
    extra_on: Vec<u32>,
    /// The cells about to have a handle end below them, which `ends` does
    /// not count yet, sorted: ancestors or self of what `extra` names (D10,
    /// point 2). A moved subtree's new ancestors need none: what one would
    /// reach through the subtree, a cell of the subtree with a handle end
    /// reaches too, and its ceiling is within theirs.
    pending: Pending,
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
        if n > FEW_EXTRA {
            reserve(&mut extra_held, n)?;
            reserve(&mut extra_on, n)?;
            extra_held.extend(0..n as u32);
            extra_on.extend(0..n as u32);
            sort_by(grants, &mut extra_held, 1, |&i| extra[i as usize].holder)?;
            sort_by(grants, &mut extra_on, 1, |&i| extra[i as usize].object)?;
        }
        // Each record's cells and their ancestors, each once: on the stack
        // while they are a few.
        let mut pending = Pending::Few(Cells::new());
        for r in extra {
            let cell = match r.object {
                Object::Cell(y) => y,
                _ => HOST,
            };
            for mut x in [r.holder, cell] {
                while x != HOST {
                    grants.spend(1)?;
                    step(1);
                    pending.insert(x, 2 * n * (DEPTH_MAX as usize + 1))?;
                    x = tree.parent(x);
                }
            }
        }
        pending.settle(grants)?;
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
    #[inline(always)]
    fn has_ends(&self, x: u32) -> Result<bool, Error> {
        self.grants.spend(1)?;
        step(1);
        Ok(self.grants.ends_of(x) != 0 || self.pending.contains(x))
    }

    /// The records of `extra` for which `key` is equal, if `extra` holds
    /// any: through `index`, sorted by that key, or each in turn while
    /// they are a few.
    #[inline(always)]
    fn extra_of(
        &self,
        index: &'g [u32],
        key: impl Fn(&Rec) -> core::cmp::Ordering + Copy + 'g,
    ) -> Option<impl Iterator<Item = Rec> + 'g> {
        let extra = self.extra;
        if extra.is_empty() {
            return None;
        }
        let (few, many) = match index.is_empty() {
            true => (extra, &[][..]),
            false => {
                let lo = index.partition_point(|&i| key(&extra[i as usize]).is_lt());
                let hi = lo + index[lo..].partition_point(|&i| key(&extra[i as usize]).is_eq());
                (&[][..], &index[lo..hi])
            }
        };
        let few = few.iter().copied().filter(move |r| key(r).is_eq());
        let found = few.chain(many.iter().map(move |&i| extra[i as usize]));
        Some(found)
    }

    /// Each record of the table's `table` and of `extra`, a unit each,
    /// looked at by `f` whether it follows it or not (D10, P2).
    #[inline(always)]
    fn each<K>(
        &self,
        table: &[(K, u32)],
        extra: Option<impl Iterator<Item = Rec>>,
        mut f: impl FnMut(Rec) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.grants.spend(table.len() as u32)?;
        step(table.len() as u64);
        for &(_, id) in table {
            f(Rec::of(self.grants.used(id)))?;
        }
        for r in extra.into_iter().flatten() {
            self.grants.spend(1)?;
            step(1);
            f(r)?;
        }
        Ok(())
    }

    /// The records `cell` holds, the table's then `extra`'s, each looked
    /// at by `f`.
    #[inline(always)]
    fn each_held(&self, cell: u32, f: impl FnMut(Rec) -> Result<(), Error>) -> Result<(), Error> {
        let table = under(&self.grants.by_holder, cell);
        let extra = self.extra_of(&self.extra_held, move |r| r.holder.cmp(&cell));
        self.each(table, extra, f)
    }

    /// The records on `object` in `table` (the table's, given) and in
    /// `extra`, each looked at by `f`.
    #[inline(always)]
    fn each_on(
        &self,
        table: &[(Object, u32)],
        object: Object,
        f: impl FnMut(Rec) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let extra = self.extra_of(&self.extra_on, move |r| r.object.cmp(&object));
        self.each(table, extra, f)
    }

    /// The table's records on `object` if this walk expands its holders
    /// now: the first time only, as each expansion reaches all of them. An
    /// object of two grants or fewer in the table is expanded each time,
    /// without a mark.
    #[inline(always)]
    fn expand(&self, object: Object) -> Result<Option<&'g [(Object, u32)]>, Error> {
        let index = &self.grants.by_object;
        self.grants.spend(1)?;
        step(1);
        let table = under(index, object);
        if table.len() <= 2 {
            return Ok(Some(table));
        }
        // Its place in the index: the mark's.
        let at = (table.as_ptr() as usize - index.as_ptr() as usize)
            / core::mem::size_of::<(Object, u32)>();
        let mut expanded = self.expanded.borrow_mut();
        let (marks, set) = &mut *expanded;
        if marks.is_empty() {
            let words = index.len().div_ceil(64);
            reserve(marks, words)?;
            marks.resize(words, 0);
        }
        let (word, bit) = (at / 64, 1 << (at % 64));
        if marks[word] & bit != 0 {
            return Ok(None);
        }
        reserve(set, 1)?;
        marks[word] |= bit;
        set.push(at);
        Ok(Some(table))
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
        let holders =
            |object, f: &mut dyn FnMut(u32) -> Result<(), Error>| match self.expand(object)? {
                Some(table) => self.each_on(table, object, |s| f(s.holder)),
                None => Ok(()),
            };
        self.each_held(x, |r| {
            match r.object {
                Object::Endpoint(e) => {
                    holders(r.object, f)?;
                    if !directed || r.rights.any(Rights::SEND) {
                        holders(Object::Endpoint(e ^ 1), f)?;
                    }
                }
                Object::Cell(y) if r.rights.any(to) => f(y)?,
                Object::Cell(_) => {}
                Object::Accel(_) => holders(r.object, f)?,
                // A view's writers reach its readers (D8, D11).
                Object::View(_) => {
                    let writes = r.rights.any(Rights::WRITE);
                    if (!directed || writes)
                        && let Some(table) = self.expand(r.object)?
                    {
                        self.each_on(table, r.object, |s| {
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
        let on = Object::Cell(x);
        self.each_on(under(&self.grants.by_object, on), on, |r| {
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
        self.grants.spend(n as u32)?;
        step(n as u64);
        let mut marks = self.seen.borrow_mut();
        // A few cells reached are kept sorted; past `FEW`, one mark per
        // node by its place, so the walk stays linear in what it reaches.
        // The ancestors of `from` are in from the start, never entered.
        let mut few = Cells::<FEW>::new();
        for &a in ancestors {
            few.insert(a);
        }
        let mut many = false;
        let mut order = Vec::new();
        let grants = self.grants;
        let mut visit = |order: &mut Vec<u32>, y: u32| -> Result<(), Error> {
            grants.spend(1)?;
            step(1);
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
                step((order.len() + ancestors.len()) as u64);
                for &x in order.iter().chain(ancestors) {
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
            for &y in order.iter().chain(ancestors) {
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
    // No cell sends anywhere, or every ceiling holds everything: no reach
    // can leave a ceiling, whatever the edges.
    let (policed, steps) = tree.policed();
    grants.spend(steps)?;
    step(u64::from(steps));
    if policed.none() {
        return Ok(());
    }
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
    // Per class, the few connected cells whose egress its ceiling does
    // not hold, if they are few (`None`: too many, every group walks). A
    // walk never enters its walkers' ancestors, and reaches only connected
    // cells: a group all of whose class's offenders are among its
    // ancestors has nothing to find, and does not walk (a tree of managers
    // under a root that sends anywhere).
    let mut offenders: Vec<Option<Cells<FEW_OFFENDERS>>> = Vec::new();
    if ceilings.len() <= FEW_POLICIES {
        reserve(&mut offenders, ceilings.len())?;
        for &ceiling in &ceilings {
            let mut bad: Cells<FEW_POLICIES> = Cells::new();
            for (k, e) in policies.iter().enumerate() {
                if !within(grants, e, ceiling)? {
                    bad.insert(k as u32);
                }
            }
            let mut found = Some(Cells::new());
            let each =
                1 + bad.len as u32 * (1 + policies.iter().map(|e| rules(e)).max().unwrap_or(0));
            for &c in &near {
                grants.spend(each)?;
                step(u64::from(each));
                let e = tree.egress(c);
                if bad.few[..bad.len]
                    .iter()
                    .any(|&k| policies[k as usize] == e)
                    && found.as_mut().is_some_and(|f| !f.insert(c))
                {
                    found = None;
                    break;
                }
            }
            offenders.push(found);
        }
    }
    let mut group = Vec::new();
    for same in classed.chunk_by(|a, b| a.0 == b.0 && a.1 == b.1) {
        if let Some(Some(off)) = offenders.get(same[0].1 as usize) {
            let parent = same[0].0;
            let mut above = true;
            for &o in &off.few[..off.len] {
                grants.spend(DEPTH_MAX as u32)?;
                step(DEPTH_MAX as u64);
                above &= parent != HOST && (o == parent || tree.is_ancestor(o, parent));
            }
            if above {
                continue;
            }
        }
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
