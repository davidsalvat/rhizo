//! The promotions of an end that goes by parts (design D2 of
//! `tree-in-parts`): a walk over the sealed subtree of the cell that ended
//! notes, node by node, what deciding them needs of the subtree; then one
//! step promotes them out of it, all decided together, before any other
//! cell of the subtree ends.

use super::budgets::{Extra, NetBudget};
use super::lag::Lag;
use super::{CLOSING, Domain, Ended, Fresh, HOST, LAG, OnParentEnd, Policy, SEALED, Tree, WHOLE};
use super::{Room, ask, reserve, unreserved};
use crate::Error;
use crate::limits::{CHILDREN_MAX, DEPTH_MAX, WEIGHT_MAX};
use alloc::sync::Arc;
use alloc::vec::Vec;

/// What a walk notes of the cells an end would promote: those whose policy
/// is `promote` with none like them between them and the cell that ended.
/// Made while the subtree is sealed, and good while it stays so.
#[derive(Debug, Default)]
pub struct Kept {
    /// In post-order, so that a cell's own come right before it.
    notes: Vec<Note>,
    /// By depth, the sums over the nodes passed whose parent was not.
    sums: [Sums; DEPTH_MAX as usize + 2],
    /// Nodes passed, and the last one.
    passed: u32,
    last: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct Sums {
    nodes: u32,
    /// The weights of the nodes at this depth alone.
    weight: u32,
    kept: u32,
    net: Option<NetBudget>,
}

#[derive(Debug, Clone, Copy)]
struct Note {
    id: u32,
    /// Its place in post-order, from 1.
    order: u32,
    depth: u8,
    weight: u16,
    cap: u32,
    what: What,
}

#[derive(Debug, Clone, Copy)]
enum What {
    /// A cell to promote: the nodes of its subtree, what they took of the
    /// network budget above, and, from the step, its part of its domain's
    /// CPU time.
    Kept {
        count: u32,
        net: NetBudget,
        part: u64,
    },
    /// One that ends above such cells: how many, and its children's weight.
    Above { kept: u32, weight: u32 },
}

/// What the notes above one come to, by depth, as they are read backwards:
/// a parent then comes before its children.
#[derive(Clone, Copy, Default)]
struct Level {
    part: u128,
    /// The weight it shares with its children.
    shared: u128,
    /// The least even part of a cap down to it that ends.
    cap: u32,
}

/// A cell to promote that has a place, and what it gets.
#[derive(Clone, Copy)]
struct Fit {
    id: u32,
    parent: u32,
    count: u32,
    cap: u32,
    weight: u16,
    net: NetBudget,
}

/// What each cell a walk promotes may take: its policies with their new
/// weight, its record, its domain, its budget or lender, and its places in
/// the lists of the promoted.
const PROMOTED: usize = 512;
const _: () = assert!(
    size_of::<Policy>() + size_of::<Lag>() + size_of::<Domain>() + size_of::<Extra>() + 64
        <= PROMOTED
);

impl Kept {
    /// Notes nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The walk over the subtree of `top`, which ends, passes node `id`:
    /// every node once, in post-order, `top` last. Without memory the
    /// notes are of no use any more.
    pub fn pass(&mut self, tree: &Tree, top: u32, id: u32) -> Result<(), Error> {
        let n = tree.get(id).ok_or(Error::NotFound)?;
        let depth = usize::from(n.level());
        let below = core::mem::take(&mut self.sums[depth + 1]);
        let count = below.nodes + 1;
        let net = (tree.net(id).or(below.net)).unwrap_or(NetBudget::ZERO);
        (self.passed, self.last) = (self.passed + 1, id);
        let (kept, what) = if id != top && n.on_parent_end() == OnParentEnd::Promote {
            // Those below it stay below it.
            let before = self.passed - count;
            while self.notes.last().is_some_and(|n| n.order > before) {
                self.notes.pop();
            }
            let part = 0;
            (1, Some(What::Kept { count, net, part }))
        } else {
            let (kept, weight) = (below.kept, below.weight);
            (kept, (kept != 0).then_some(What::Above { kept, weight }))
        };
        if let Some(what) = what {
            if self.notes.len() == self.notes.capacity() {
                reserve(&mut self.notes, 1)?;
            }
            self.notes.push(Note {
                id,
                order: self.passed,
                depth: n.level(),
                weight: n.weight(),
                cap: n.cpu_max,
                what,
            });
        }
        let at = &mut self.sums[depth];
        at.nodes += count;
        at.weight += u32::from(n.weight());
        at.kept += kept;
        at.net = Some(at.net.unwrap_or(NetBudget::ZERO).add(net));
        Ok(())
    }

    /// The most cells the end can promote: a root's weight is a part of at
    /// most `WEIGHT_MAX`, and a capped ancestor has fewer places.
    pub fn most(&self) -> usize {
        self.notes.len().min(usize::from(WEIGHT_MAX))
    }

    /// Whether the end promotes no cell.
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }
}

impl Tree {
    /// How many children of cell `id` did not end: a dead one is about to
    /// leave its place.
    pub(super) fn living_children(&self, id: u32) -> usize {
        match self.tops {
            0 => usize::from(self.node(id).children),
            _ => (self.children(id))
                .filter(|&c| !self.node(c).is_dead())
                .count(),
        }
    }

    /// Promotes out of the sealed subtree of dead cell `id` the cells that
    /// `kept` noted (design D2 of `tree-in-parts`), as [`end`](Self::end)
    /// of a cell under no walk would, all decided together from the tree as
    /// it is: caps, weights, room, and who is unfit. The others stay below
    /// `id`, those unfit among them, for the walk to end one by one.
    ///
    /// What they reserved leaves `id` and every cell down to them in the
    /// same step as it leaves the cells above, so no budget grows. Each is
    /// then the top of a walk of its own, sealed and marked; the depth,
    /// domain, number and cap of the cells below it wait in a record on it,
    /// applied by [`apply_lag`](Self::apply_lag) as that walk passes and
    /// read meanwhile through [`standing`](Self::standing). Until the
    /// record is gone it is not ended, moved or cleared, nor a dead node
    /// below it removed ([`Error::Closing`]).
    ///
    /// Returns them, with [`Ended::unfit`] in the walk's order,
    /// [`Ended::owed`] of those promoted alone, and no cell gone. It grows
    /// with the cells noted and their siblings, not with their subtrees.
    /// Nothing changes on an error: `NoMemory`, if `hold` does not give the
    /// room for all of them among others, or [`Error::Closing`] while
    /// a walk below is open or one above has not applied its record.
    pub fn promote_below(
        &mut self,
        id: u32,
        now: u64,
        fresh: Fresh,
        kept: &mut Kept,
        hold: Room,
    ) -> Result<Ended, Error> {
        let mut ended = Ended::default();
        let n = self.get(id).ok_or(Error::NotFound)?;
        if !n.is_dead() || kept.last != id {
            return Err(Error::Invalid);
        }
        if n.flags & LAG != 0 || self.in_lag(id) || self.tops > 1 && self.walks_below(id) {
            return Err(Error::Closing);
        }
        if kept.is_empty() {
            return Ok(ended);
        }
        let to = self.cpu_holder(n.parent).unwrap_or(HOST);
        let root = self.root_of(id).expect("a cell's root");
        let whole = self.stand(id, to, root, kept);
        // A hair more, as in `remove`.
        let (left, hair) = (u128::from(self.node(root).weight()), whole >> 32);
        let weight = |note: &Note, part: u64| match to {
            HOST => ((left * u128::from(part) + hair) / whole) as u16,
            _ => note.weight,
        };
        // Those that would get something, by depth: `remove` comes to them
        // level by level, each level in the walk's order.
        let mut ranks = [0; DEPTH_MAX as usize + 1];
        let mut all = 0;
        for note in &kept.notes {
            if let What::Kept { part, .. } = note.what {
                all += 1;
                let gets = note.cap != 0 && weight(note, part) != 0;
                ranks[usize::from(note.depth)] += usize::from(gets);
            }
        }
        let mut fit = 0;
        for rank in &mut ranks {
            (*rank, fit) = (fit, fit + *rank);
        }
        if to != HOST {
            fit = fit.min(usize::from(CHILDREN_MAX).saturating_sub(self.living_children(to)));
        }
        let mut fits = Vec::new();
        reserve(&mut fits, fit)?;
        fits.resize(fit, None);
        reserve(&mut ended.unfit, all - fit)?;
        for note in &kept.notes {
            let What::Kept { count, net, part } = note.what else {
                continue;
            };
            let weight = weight(note, part);
            let rank = &mut ranks[usize::from(note.depth)];
            let why = match (note.cap, weight, *rank < fit) {
                (0, ..) => "no part left of a CPU cap",
                (_, 0, _) => "no part left of a CPU weight",
                (.., false) => "no room under its capped ancestor",
                _ => {
                    fits[*rank] = Some(Fit {
                        id: note.id,
                        parent: self.node(note.id).parent,
                        count,
                        cap: note.cap,
                        weight,
                        net,
                    });
                    *rank += 1;
                    continue;
                }
            };
            ended.unfit.push((note.id, why));
        }
        if fit != 0 {
            kept.owed(&ended.unfit, &mut ended.owed)?;
            self.promote(id, to, root, now, fresh, &fits, hold, &mut ended)?;
        }
        Ok(ended)
    }

    /// Notes in `kept` the cap and the part of its domain's CPU time of
    /// each cell noted, as `id`, below `root`, ends and they go to `to`.
    /// Returns what the parts are of.
    fn stand(&self, id: u32, to: u32, root: u32, kept: &mut Kept) -> u128 {
        let mut levels = [Level::default(); DEPTH_MAX as usize + 1];
        let mut sum = 0;
        for note in kept.notes.iter_mut().rev() {
            let up = levels[usize::from(note.depth) - 1];
            let part_of_up = |w: u16| (up.part * u128::from(w)).div_ceil(up.shared);
            match &mut note.what {
                What::Above { kept, weight } => {
                    let (part, own, cap) = match note.id == id {
                        true if root == id => (WHOLE, self.node(id).weight(), u32::MAX),
                        true => (self.part(id, &mut None), note.weight, u32::MAX),
                        false => (part_of_up(note.weight), note.weight, up.cap),
                    };
                    let share = match note.cap {
                        u32::MAX => u32::MAX,
                        cap => cap / *kept,
                    };
                    levels[usize::from(note.depth)] = Level {
                        part,
                        // A root's own may have grown by what it lent.
                        shared: u128::from(own) + u128::from(*weight),
                        cap: cap.min(share),
                    };
                }
                What::Kept { part, .. } => {
                    note.cap = note.cap.min(up.cap);
                    *part = match (to, note.cap) {
                        // The whole, one unit less: the hair makes up for it.
                        (HOST, 1..) => part_of_up(note.weight).try_into().unwrap_or(u64::MAX),
                        _ => 0,
                    };
                    sum += u128::from(*part);
                }
            }
        }
        match root == id {
            true => sum.max(1),
            false => WHOLE,
        }
    }

    /// Promotes `fits`, all there, out of the subtree of `id`, which ended,
    /// to `to`; `root` is the root of their domain.
    #[allow(clippy::too_many_arguments, reason = "one decision, made above")]
    fn promote(
        &mut self,
        id: u32,
        to: u32,
        root: u32,
        now: u64,
        fresh: Fresh,
        fits: &[Option<Fit>],
        hold: Room,
        ended: &mut Ended,
    ) -> Result<(), Error> {
        let each = || fits.iter().flatten();
        let fit = fits.len();
        ask(hold, fit * PROMOTED)?;
        let mut policies = Vec::new();
        reserve(&mut policies, fit)?;
        for f in each() {
            let p = &self.node(f.id).policy;
            policies.push(match p.weight != f.weight {
                true => self.weighing(f.id, f.weight)?,
                false => p.clone(),
            });
        }
        reserve(&mut ended.promoted, fit)?;
        reserve(&mut ended.refused, fit)?;
        reserve(&mut self.lags, fit)?;
        // Whom the weight of new roots is taken from, as in `remove`.
        let mut lender = HOST;
        let mut domains = Vec::new();
        let mut rest: Option<Arc<Policy>> = None;
        if to == HOST {
            let left = self.node(root).weight() - each().map(|f| f.weight).sum::<u16>();
            rest = Some(self.weighing(root, left)?);
            lender = if root == id { self.lender(id) } else { root };
            reserve(&mut self.domains, fit)?;
            self.family_room()?;
            reserve(&mut domains, fit)?;
        }
        if lender != HOST || !self.extras.is_empty() {
            reserve(&mut self.extras, fit)?;
        }
        if to == HOST {
            domains.extend(each().map(|_| fresh()));
        }
        // Nothing fails from here.
        if let Some(rest) = rest {
            self.node_mut(root).policy = rest;
        }
        if to == HOST {
            self.lend_all(each().map(|f| f.id), lender);
        }
        for (f, policy) in each().zip(policies) {
            let n = self.node_mut(f.id);
            n.policy = policy;
            // The record on it lowers the caps of the cells below.
            n.cpu_max = n.cpu_max.min(f.cap);
            n.set(SEALED | CLOSING, true);
            let charge = n.limits.charge();
            self.release(f.parent, to, charge);
            self.net_promote(f.id, to, f.net);
            self.keep_deadline(f.id, to, now);
        }
        self.tops += fit as u32;
        self.drop_empty_extras();
        let mut last = HOST;
        for f in each().filter(|f| core::mem::replace(&mut last, f.parent) != f.parent) {
            self.unlink_sealed(f.parent);
        }
        let depth = self.get(to).map_or(0, |n| n.level()) + 1;
        for (k, f) in each().enumerate() {
            let n = self.node_mut(f.id);
            let shift = n.level() - depth;
            n.set_level(depth);
            let joins = domains.get(k).map(|&domain| {
                let next = self.move_counted(f.id, f.count, domain);
                self.family_born(domain);
                (domain, next)
            });
            if to != HOST {
                self.link(f.id, to);
            }
            self.touch(f.id);
            debug_assert!(
                !unreserved(self.node(f.id)),
                "it fitted its parent's memory"
            );
            self.node_mut(f.id).set(LAG, true);
            self.lags.push(Lag {
                top: f.id,
                from: id,
                shift,
                joins,
                cap: f.cap,
                left: f.count - 1,
            });
            ended.promoted.push(f.id);
        }
        // Once for all: a cell can leave thousands promoted.
        self.lags.sort_unstable_by_key(|l| l.top);
        Ok(())
    }

    /// Unlinks from `parent`, which ends, its children that are tops: one
    /// pass over them all.
    fn unlink_sealed(&mut self, parent: u32) {
        let mut at = self.node(parent).first_child;
        let (mut last, mut out) = (HOST, 0);
        while at != HOST {
            let n = self.node_mut(at);
            let next = n.next_sibling;
            if n.is_sealed() {
                (n.parent, n.next_sibling, out) = (HOST, HOST, out + 1);
                match last {
                    HOST => self.node_mut(parent).first_child = next,
                    last => self.node_mut(last).next_sibling = next,
                }
            } else {
                last = at;
            }
            at = next;
        }
        self.node_mut(parent).children -= out;
    }
}

impl Kept {
    /// Lists in `owed` ([`Ended::owed`]) the capped cells that end above
    /// each cell noted but the `unfit`, those of one cell together.
    fn owed(
        &self,
        unfit: &[(u32, &'static str)],
        owed: &mut Vec<(u32, u32, u32)>,
    ) -> Result<(), Error> {
        let mut levels = [(HOST, 0); DEPTH_MAX as usize + 1];
        let mut unfit = unfit.iter().rev().peekable();
        for note in self.notes.iter().rev() {
            let depth = usize::from(note.depth);
            match note.what {
                What::Above { kept, .. } => {
                    let parts = if note.cap == u32::MAX { 0 } else { kept };
                    levels[depth] = (note.id, parts);
                }
                What::Kept { .. } if unfit.next_if(|u| u.0 == note.id).is_some() => {}
                What::Kept { .. } => {
                    for &(from, parts) in levels[..depth].iter().rev().filter(|l| l.1 != 0) {
                        if owed.len() == owed.capacity() {
                            reserve(owed, 1)?;
                        }
                        owed.push((from, note.id, parts));
                    }
                }
            }
        }
        Ok(())
    }
}
