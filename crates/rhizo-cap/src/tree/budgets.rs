//! Network budgets and deadlines in the tree (design D1 and D3 of
//! `add-budgets-v2`).
//!
//! A cell's network budget is carved from its *owner above*: the nearest
//! ancestor with a budget of its own. A cell without one charges its
//! owner's, itself included ([`Tree::owner`]); with no owner it is
//! unlimited on the card. Each budget keeps what is left of it beside what
//! is carved from it, so that a change touches the owners above it alone;
//! and the tree notes the cells whose parent or budget changed, for the
//! sockets to follow ([`Tree::take_touched`]).
//!
//! A deadline's clock runs while its cell is live and stops while it is
//! suspended or a template ([`Tree::pause`], [`Tree::resume`]). Time is
//! passed in, never read.
//!
//! Both are kept beside the nodes, in [`Tree::extras`], only for the cells
//! that have one: a node stays within a cache line, and a tree without
//! any pays one test per operation.

use super::{HOST, Tree};
use crate::{Error, reserve};
use alloc::vec::Vec;

/// What a cell may take of the network card: bytes per second in each
/// direction and TCP connections open at once. `u64::MAX` / `u32::MAX`:
/// no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetBudget {
    pub bps: u64,
    pub conns: u32,
}

impl NetBudget {
    pub const ZERO: Self = Self { bps: 0, conns: 0 };
    pub const UNLIMITED: Self = Self {
        bps: u64::MAX,
        conns: u32::MAX,
    };

    pub(super) fn add(self, b: Self) -> Self {
        Self {
            bps: self.bps.saturating_add(b.bps),
            conns: self.conns.saturating_add(b.conns),
        }
    }

    /// `self - b` where `self` is a budget: no limit stays no limit.
    fn left(self, b: Self) -> Self {
        Self {
            bps: match self.bps {
                u64::MAX => u64::MAX,
                x => x.saturating_sub(b.bps),
            },
            conns: match self.conns {
                u32::MAX => u32::MAX,
                x => x.saturating_sub(b.conns),
            },
        }
    }

    /// Whether `self` (what is carved) fits in `budget`.
    fn fits(self, budget: Self) -> bool {
        (budget.bps == u64::MAX || self.bps <= budget.bps)
            && (budget.conns == u32::MAX || self.conns <= budget.conns)
    }
}

/// A cell's budget of its own, and what is left of it for the cells that
/// charge it, beside the budgets carved from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Own {
    all: NetBudget,
    left: NetBudget,
}

impl Own {
    /// `all`, with `carved` taken from it.
    fn new(all: NetBudget, carved: NetBudget) -> Self {
        let left = all.left(carved);
        Self { all, left }
    }
}

/// Most cells noted one by one. Each may move the entries of a sorted table:
/// one pass over the whole tree costs less than doing that more often.
const TOUCHED_MAX: usize = 32;

/// The cells whose parent or network budget changed.
#[derive(Debug, Clone, Default)]
pub struct Touched {
    /// Each at least once, in no order; one may be gone.
    pub cells: Vec<u32>,
    /// Any other may have changed too: the first budget was set, or there
    /// were too many to note, or no memory to.
    pub all: bool,
}

/// What the sockets did not follow yet: no part of what the tree is.
#[derive(Debug, Clone, Default)]
pub(super) struct Unseen {
    touched: Touched,
    /// The earliest a clock was set to go off.
    clock: Option<u64>,
}

impl Unseen {
    fn clock_set(&mut self, clock: Clock) {
        if let Clock::At(at) = clock {
            self.clock = Some(self.clock.map_or(at, |c| c.min(at)));
        }
    }
}

impl PartialEq for Unseen {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Unseen {}

/// A budget of a cell's own with no limit on either part is no budget:
/// one form each.
fn normal(net: Option<NetBudget>) -> Option<NetBudget> {
    net.filter(|b| *b != NetBudget::UNLIMITED)
}

/// What happens to a cell's subtree at its deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnDeadline {
    Suspend = 1,
    Kill = 2,
}

/// A deadline's clock: running toward a monotonic time, or stopped with
/// the time left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clock {
    At(u64),
    Left(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Deadline {
    clock: Clock,
    on: OnDeadline,
}

impl Deadline {
    /// The time left at `now`, 0 if past.
    fn left(self, now: u64) -> u64 {
        match self.clock {
            Clock::At(at) => at.saturating_sub(now),
            Clock::Left(left) => left,
        }
    }
}

/// A cell's network budget of its own, its deadline, whom its CPU weight
/// was taken from when it was promoted ([`HOST`]: nobody), what its module
/// children spent, and the memory of its module budget that channels of its
/// ended modules hold, kept while it has any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Extra {
    id: u32,
    net: Option<Own>,
    deadline: Option<Deadline>,
    lender: u32,
    /// The CPU time of its module budget that is spent, from its first
    /// module child until it ends (design D2 of `spend-module-cpu-time`).
    spent: Option<u64>,
    rooms: u64,
}

impl Extra {
    /// Cell `id`'s, empty.
    fn none(id: u32) -> Self {
        Self {
            id,
            net: None,
            deadline: None,
            lender: HOST,
            spent: None,
            rooms: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.net.is_none()
            && self.deadline.is_none()
            && self.lender == HOST
            && self.spent.is_none()
            && self.rooms == 0
    }
}

impl Tree {
    fn extra(&self, id: u32) -> Option<&Extra> {
        let i = self.extras.binary_search_by_key(&id, |e| e.id).ok()?;
        Some(&self.extras[i])
    }

    /// Changes cell `id`'s extra with `f`, which may add it (room made
    /// beforehand) or empty it, dropping it.
    fn change(&mut self, id: u32, f: impl FnOnce(&mut Extra)) {
        let at = self.extras.binary_search_by_key(&id, |e| e.id);
        let mut e = match at {
            Ok(i) => self.extras[i],
            Err(_) => Extra::none(id),
        };
        let was = (e.net, e.deadline);
        f(&mut e);
        let keep = !e.is_empty();
        if e.net != was.0 {
            let one = self.nets;
            self.nets = one + u32::from(e.net.is_some()) - u32::from(was.0.is_some());
            self.unseen.touched.all |= one == 0;
            self.touch(id);
        }
        if e.deadline != was.1
            && let Some(Deadline { clock, .. }) = e.deadline
        {
            self.unseen.clock_set(clock);
        }
        match (at, keep) {
            (Ok(i), true) => self.extras[i] = e,
            (Ok(i), false) => {
                self.extras.remove(i);
            }
            (Err(i), true) => {
                debug_assert!(self.extras.len() < self.extras.capacity(), "room made");
                self.extras.insert(i, e);
            }
            (Err(_), false) => {}
        }
    }

    /// Room for `n` more extras.
    pub(super) fn extras_room(&mut self, n: usize) -> Result<(), Error> {
        match self.extras.is_empty() {
            true => Ok(()), // nothing to copy or promote
            false => reserve(&mut self.extras, n),
        }
    }

    /// The cells `gone` left the tree, newest first: their extras go.
    pub(super) fn drop_extras(&mut self, gone: &[u32]) {
        if !self.extras.is_empty() {
            let gone = |c: u32| gone.binary_search_by(|g| c.cmp(g)).is_ok();
            let nets = &mut self.nets;
            self.extras.retain_mut(|e| {
                *nets -= u32::from(e.net.is_some() && gone(e.id));
                if gone(e.lender) {
                    e.lender = HOST;
                }
                !gone(e.id) && !e.is_empty()
            });
        }
    }

    /// Cell `old` is now `new` ([`rekey`](Self::rekey)).
    pub(super) fn rekey_extra(&mut self, old: u32, new: u32) {
        if self.extras.is_empty() {
            return; // a resume pays one test
        }
        for e in self.extras.iter_mut().filter(|e| e.lender == old) {
            e.lender = new;
        }
        if let Ok(i) = self.extras.binary_search_by_key(&old, |e| e.id) {
            let mut e = self.extras.remove(i);
            e.id = new;
            let at = self.extras.partition_point(|x| x.id < new);
            self.extras.insert(at, e); // the room `old` left
        }
        self.touch(old);
        self.touch(new);
        let mut c = self.node(new).first_child;
        while self.nets != 0 && c != HOST {
            self.touch(c);
            c = self.node(c).next_sibling;
        }
    }

    /// Copy `id` of cell `source` gets its extra (room made beforehand).
    #[inline(always)]
    pub(super) fn copy_extra(&mut self, source: u32, id: u32) {
        if !self.extras.is_empty() {
            self.copied(source, id); // a fork pays one test
        }
    }

    #[cold]
    #[inline(never)]
    fn copied(&mut self, source: u32, id: u32) {
        if let Some(&e) = self.extra(source) {
            // A copy's weight was taken from nobody, its module budget
            // is what its source had left, and it has no channels of modules.
            let (lender, spent) = (HOST, None);
            // Nor any cell below it.
            let net = e.net.map(|n| Own::new(n.all, NetBudget::ZERO));
            self.change(id, |x| {
                *x = Extra {
                    id,
                    net,
                    lender,
                    spent,
                    rooms: 0,
                    ..e
                }
            });
            if let Some(net) = net {
                self.carve(self.owner_above(id), net.all, NetBudget::ZERO);
            }
        }
        self.touch(id);
    }

    /// The CPU time of cell `id`'s module budget that is spent.
    pub(super) fn spent(&self, id: u32) -> u64 {
        self.extra(id).and_then(|e| e.spent).unwrap_or(0)
    }

    /// Whether cell `id` has a record of what its modules spend.
    pub(super) fn spends(&self, id: u32) -> bool {
        self.extra(id).is_some_and(|e| e.spent.is_some())
    }

    /// Makes that record, with nothing spent, if cell `id` has none (room
    /// made beforehand).
    pub(super) fn start_spending(&mut self, id: u32) {
        self.change(id, |e| e.spent = e.spent.or(Some(0)));
    }

    /// Cell `id`, with a module child, spends `ns` of its module budget.
    pub(super) fn spend_modules(&mut self, id: u32, ns: u64) {
        self.change(id, |e| e.spent = e.spent.map(|s| s.saturating_add(ns)));
    }

    /// Cell `id` has a new module budget, of which nothing is spent.
    pub(super) fn spent_none(&mut self, id: u32) {
        if self.spent(id) != 0 {
            self.change(id, |e| e.spent = Some(0));
        }
    }

    /// The memory of cell `id`'s module budget that channels of its ended
    /// modules hold.
    pub fn module_rooms(&self, id: u32) -> u64 {
        self.extra(id).map_or(0, |e| e.rooms)
    }

    /// Channels of the ended modules of cell `id` hold `bytes` of its module
    /// budget from now on (change `channels-outlive-their-creator`).
    pub fn set_module_rooms(&mut self, id: u32, bytes: u64) -> Result<(), Error> {
        self.get(id).ok_or(Error::NotFound)?;
        if self.module_rooms(id) != bytes {
            reserve(&mut self.extras, 1)?;
            self.change(id, |e| e.rooms = bytes);
        }
        Ok(())
    }

    /// Whom cell `id`'s weight was taken from ([`HOST`]: nobody).
    pub fn lender(&self, id: u32) -> u32 {
        self.extra(id).map_or(HOST, |e| e.lender)
    }

    /// Cell `id`'s weight was taken from `lender` ([`HOST`]: nobody), with
    /// room for one extra.
    pub(super) fn lend(&mut self, id: u32, lender: u32) {
        if self.lender(id) != lender {
            self.change(id, |e| e.lender = lender);
        }
    }

    /// [`lend`](Self::lend) of the cells `ids`, each given an extra, empty
    /// or not, with room for as many: one sort, not an insertion each. None
    /// while there are none and nobody lends.
    pub(super) fn lend_all(&mut self, ids: impl Iterator<Item = u32>, lender: u32) {
        let known = self.extras.len();
        if known == 0 && lender == HOST {
            return;
        }
        for id in ids {
            match self.extras[..known].binary_search_by_key(&id, |e| e.id) {
                Ok(i) => self.extras[i].lender = lender,
                Err(_) => self.extras.push(Extra {
                    lender,
                    ..Extra::none(id)
                }),
            }
        }
        self.extras.sort_unstable_by_key(|e| e.id);
    }

    /// Drops the extras [`lend_all`](Self::lend_all) made and nothing filled.
    pub(super) fn drop_empty_extras(&mut self) {
        self.extras.retain(|e| !e.is_empty());
    }

    /// Root `id` ends: what it lent is owed to its own lender, returned.
    pub(super) fn owe_to_lender(&mut self, id: u32) -> u32 {
        let lender = self.lender(id);
        self.extras.retain_mut(|e| {
            if e.lender == id {
                e.lender = lender;
            }
            !e.is_empty()
        });
        lender
    }

    /// Cell `id`'s network budget of its own, if any.
    pub fn net(&self, id: u32) -> Option<NetBudget> {
        Some(self.extra(id)?.net?.all)
    }

    /// Cell `id`'s deadline as the time left at `now` (0 if past) and its
    /// action.
    pub fn deadline(&self, id: u32, now: u64) -> Option<(u64, OnDeadline)> {
        self.extra(id)?.deadline.map(|d| (d.left(now), d.on))
    }

    /// The nearest of cell `id` and its ancestors with a network budget of
    /// its own, whose budget `id` charges; `None`: unlimited on the card.
    pub fn owner(&self, id: u32) -> Option<u32> {
        if self.nets == 0 {
            return None;
        }
        let mut at = id;
        while let Some(n) = self.get(at) {
            if self.net(at).is_some() {
                return Some(at);
            }
            at = n.parent;
        }
        None
    }

    /// The owner above cell `id`, which its budget of its own is carved
    /// from.
    fn owner_above(&self, id: u32) -> Option<u32> {
        let parent = self.get(id)?.parent;
        (parent != HOST).then(|| self.owner(parent)).flatten()
    }

    /// The sum of the budgets carved from what charges cell `id`'s
    /// budget: each branch below it down to its first cell with a budget
    /// of its own. The walk down to them gives up past an eighth as many
    /// nodes as there are budgets, each of which is then looked at, in one
    /// pass over the tree.
    fn carved(&self, id: u32) -> NetBudget {
        if self.nets == 0 {
            return NetBudget::ZERO;
        }
        let mut nodes = 8 + self.nets / 8;
        self.carved_within(id, &mut nodes).unwrap_or_else(|| {
            let mut sum = NetBudget::ZERO;
            // Both by identifier; siblings often follow one another.
            let (mut nodes, mut last) = (self.iter(), (HOST, false));
            for e in self.extras.iter().filter(|e| e.id != id) {
                let Some(net) = e.net else {
                    continue;
                };
                let n = nodes.find(|n| n.id == e.id).expect("a cell of the tree");
                if last.0 != n.parent {
                    let mut at = n.parent;
                    while at != id && at != HOST && self.net(at).is_none() {
                        at = self.node(at).parent;
                    }
                    last = (n.parent, at == id);
                }
                if last.1 {
                    sum = sum.add(net.all);
                }
            }
            sum
        })
    }

    /// [`carved`](Self::carved), `None` past `nodes` more nodes.
    fn carved_within(&self, id: u32, nodes: &mut u32) -> Option<NetBudget> {
        let mut sum = NetBudget::ZERO;
        for c in self.children(id) {
            *nodes = nodes.checked_sub(1)?;
            sum = sum.add(match self.net(c) {
                Some(net) => net,
                None => self.carved_within(c, nodes)?,
            });
        }
        Some(sum)
    }

    /// Owner `owner`, if any, has `more` carved from it, and `back` no more.
    fn carve(&mut self, owner: Option<u32>, more: NetBudget, back: NetBudget) {
        if let Some(owner) = owner {
            self.change(owner, |e| {
                e.net = e.net.map(|n| Own {
                    left: n.left.add(back).left(more),
                    ..n
                });
            });
        }
    }

    /// Cell `id` leaves its place with its subtree, or ends: the owner above
    /// gets back what they took. Returns that, for where they go.
    #[inline(always)]
    pub(super) fn uncarve(&mut self, id: u32) -> NetBudget {
        match self.nets {
            0 => NetBudget::ZERO,
            _ => self.uncarved(id),
        }
    }

    #[cold]
    #[inline(never)]
    fn uncarved(&mut self, id: u32) -> NetBudget {
        let taken = self.taken(id);
        self.carve(self.owner_above(id), NetBudget::ZERO, taken);
        taken
    }

    /// Cell `id` came to its place with its subtree, which `takes` as much
    /// from the owner above.
    pub(super) fn carve_for(&mut self, id: u32, takes: NetBudget) {
        if self.nets != 0 {
            self.carve(self.owner_above(id), takes, NetBudget::ZERO);
        }
    }

    /// Notes that cell `id` came, went, or has another parent or budget;
    /// nothing while no cell has a budget: then there is nothing to follow,
    /// and the first one is followed whole.
    #[inline(always)]
    pub(super) fn touch(&mut self, id: u32) {
        if self.nets != 0 {
            self.note(id);
        }
    }

    #[cold]
    #[inline(never)]
    fn note(&mut self, id: u32) {
        let t = &mut self.unseen.touched;
        if t.all {
            return;
        }
        t.all = t.cells.len() == TOUCHED_MAX || reserve(&mut t.cells, 1).is_err();
        match t.all {
            true => t.cells = Vec::new(),
            false => t.cells.push(id),
        }
    }

    /// Whether a cell has a network budget of its own.
    pub fn has_nets(&self) -> bool {
        self.nets != 0
    }

    /// The cells touched since the last call, for the sockets to follow.
    pub fn take_touched(&mut self) -> Touched {
        core::mem::take(&mut self.unseen.touched)
    }

    /// The earliest time a deadline's clock was set to go off since the last
    /// call: none that runs is earlier than the least of them all.
    pub fn take_clock(&mut self) -> Option<u64> {
        self.unseen.clock.take()
    }

    /// Every cell with a network budget of its own, by identifier, with
    /// [`own_net`](Self::own_net).
    pub fn own_nets(&self) -> impl Iterator<Item = (u32, NetBudget)> {
        (self.extras.iter()).filter_map(|e| Some((e.id, e.net?.left)))
    }

    /// What cell `id`'s subtree takes from the owner above it: its own
    /// budget, or what is carved below it.
    pub(super) fn taken(&self, id: u32) -> NetBudget {
        self.net(id).unwrap_or_else(|| self.carved(id))
    }

    /// What is left for the cells charging owner `id`'s budget, beside the
    /// budgets carved from it; `None` if `id` has no budget of its own.
    pub fn own_net(&self, id: u32) -> Option<NetBudget> {
        Some(self.extra(id)?.net?.left)
    }

    /// Whether `owner` (if any) holds what is carved from it now, less
    /// `back`, plus `more`.
    fn holds(&self, owner: Option<u32>, more: NetBudget, back: NetBudget) -> bool {
        owner.is_none_or(|o| more.fits(self.own_net(o).expect("an owner").add(back)))
    }

    /// Sets cell `id`'s network budget of its own (`None`: none, so it
    /// charges its owner's). It is carved from the owner above, as if its
    /// old one were given back, and must hold what is carved below it:
    /// refused with [`Error::Budget`] otherwise. Open connections are no
    /// part of it: a budget below them refuses new ones until enough
    /// close. Only the host sets budgets (decision 4 of
    /// `add-budgets-v2`); the kernel checks a scoped client's narrowing.
    pub fn set_net(&mut self, id: u32, net: Option<NetBudget>) -> Result<(), Error> {
        self.get(id).ok_or(Error::NotFound)?;
        self.unsealed(id)?;
        let net = normal(net);
        let old = self.extra(id).and_then(|e| e.net);
        // A part with no limit does not say what is carved from it.
        let known = old.filter(|n| n.all.bps != u64::MAX && n.all.conns != u32::MAX);
        let below = known.map_or_else(|| self.carved(id), |n| n.all.left(n.left));
        // The subtree's share of the owner above, before and after.
        let (before, after) = (old.map_or(below, |n| n.all), net.unwrap_or(below));
        if net.is_some_and(|b| !below.fits(b)) || !self.holds(self.owner_above(id), after, before) {
            return Err(Error::Budget);
        }
        if net.is_some() && self.extra(id).is_none() {
            reserve(&mut self.extras, 1)?;
        }
        self.change(id, |e| e.net = net.map(|net| Own::new(net, below)));
        self.carve(self.owner_above(id), after, before);
        Ok(())
    }

    /// Whether cell `id`'s subtree fits under the owner of `to`, which it
    /// is moved under (checked by `reparent`).
    pub(super) fn net_moves(&self, id: u32, to: u32) -> bool {
        let owner = self.owner(to);
        owner == self.owner_above(id) || self.holds(owner, self.taken(id), NetBudget::ZERO)
    }

    /// Whether `count` copies of cell `id` fit under the owner above it
    /// (checked by `add_copies`).
    pub(super) fn net_copies(&self, id: u32, count: u32) -> bool {
        let Some(b) = self.net(id) else {
            return true; // the copies charge the owner's budget
        };
        let all = (0..count).fold(NetBudget::ZERO, |sum, _| sum.add(b));
        self.holds(self.owner_above(id), all, NetBudget::ZERO)
    }

    /// Cell `id` leaves its ancestors below `to` for good, by promotion
    /// (design D1 of `add-budgets-v2`): if it had an owner there, it keeps
    /// what its subtree `took` ([`taken`](Self::taken)) as a budget of its
    /// own, and every such owner loses it, so a promotion creates nothing.
    /// Called while it is still linked, with room for one extra; never fails.
    pub(super) fn net_promote(&mut self, id: u32, to: u32, took: NetBudget) {
        let stays = self.owner(to);
        let Some(mut owner) = self.owner_above(id).filter(|&o| Some(o) != stays) else {
            return; // unlimited it was, or its owner stays the same
        };
        loop {
            let above = self.owner_above(owner);
            // What is left of it stays.
            self.change(owner, |e| {
                e.net = e.net.map(|n| Own {
                    all: n.all.left(took),
                    ..n
                });
            });
            match above {
                Some(o) if Some(o) != stays => owner = o,
                _ => break,
            }
        }
        let new = normal(Some(took)).map(|took| Own::new(took, took));
        self.change(id, |e| e.net = e.net.or(new));
    }

    /// Cell `id` leaves its ancestors below `to`, by promotion: of its
    /// deadline and theirs it keeps the one with the least time left at
    /// `now` (design D2 of `bound-promotion`), its clock running until
    /// [`pause`](Self::pause) if it is an ancestor's. Called while it is
    /// still linked, with room for one extra; never fails.
    pub(super) fn keep_deadline(&mut self, id: u32, to: u32, now: u64) {
        if self.extras.is_empty() {
            return;
        }
        let own = self.extra(id).and_then(|e| e.deadline);
        let mut least = own;
        let mut at = self.node(id).parent;
        while at != to {
            if let Some(d) = self.extra(at).and_then(|e| e.deadline)
                && least.is_none_or(|l| d.left(now) < l.left(now))
            {
                least = Some(Deadline {
                    clock: Clock::At(now.saturating_add(d.left(now))),
                    on: d.on,
                });
            }
            at = self.node(at).parent;
        }
        if least != own {
            self.change(id, |e| e.deadline = least);
        }
    }

    /// The extras' invariants, for [`check`](Self::check): in order, of
    /// cells in the tree, not empty, and every owner holding what is
    /// carved from it.
    pub(super) fn check_extras(&self) -> Result<(), &'static str> {
        for w in self.extras.windows(2) {
            if w[0].id >= w[1].id {
                return Err("extras out of order");
            }
        }
        for e in &self.extras {
            if self.get(e.id).is_none() {
                return Err("an extra of a cell not in the tree");
            }
            let net = e.net.map(|n| n.all);
            if normal(net) != net || e.is_empty() {
                return Err("an extra in more than one form");
            }
            if let Some(n) = e.net {
                let mut nodes = u32::MAX;
                let carved = self.carved_within(e.id, &mut nodes);
                let carved = carved.expect("fewer nodes");
                if carved != self.carved(e.id) {
                    return Err("two sums of what is carved");
                }
                if !carved.fits(n.all) {
                    return Err("carved more than a network budget");
                }
                if n != Own::new(n.all, carved) {
                    return Err("another network budget left than there is");
                }
            }
        }
        let nets = self.extras.iter().filter(|e| e.net.is_some()).count();
        if nets != self.nets as usize {
            return Err("a wrong count of network budgets");
        }
        Ok(())
    }

    /// Sets cell `id`'s deadline: `ns` from `now` with action `on`, or
    /// none. Its clock runs if the cell is `live`, else it stays stopped
    /// until [`resume`](Self::resume). Only the host sets deadlines; the
    /// kernel checks a scoped client's narrowing.
    pub fn set_deadline(
        &mut self,
        id: u32,
        deadline: Option<(u64, OnDeadline)>,
        now: u64,
        live: bool,
    ) -> Result<(), Error> {
        self.get(id).ok_or(Error::NotFound)?;
        if deadline.is_some() && self.extra(id).is_none() {
            reserve(&mut self.extras, 1)?;
        }
        let deadline = deadline.map(|(ns, on)| Deadline {
            clock: match live {
                true => Clock::At(now.saturating_add(ns)),
                false => Clock::Left(ns),
            },
            on,
        });
        self.change(id, |e| e.deadline = deadline);
        Ok(())
    }

    /// Whether setting cell `id`'s network budget to `net` and its
    /// deadline to `deadline` (each `None`: unchanged) at `now` only
    /// narrows what it may do, as a client scoped to a subtree must
    /// (decision 4 of `add-budgets-v2`). A budget narrows if it fits the
    /// one the cell charges now (its own, else its owner's; with neither
    /// it is unlimited), and removing its own widens. A deadline narrows
    /// if it is no later than the one it has, and removing it widens; so
    /// does trading `kill` for `suspend`, which keeps the cells.
    pub fn narrows(
        &self,
        id: u32,
        net: Option<Option<NetBudget>>,
        deadline: Option<Option<(u64, OnDeadline)>>,
        now: u64,
    ) -> bool {
        let net = match net.map(normal) {
            None => true,
            Some(None) => self.net(id).is_none(),
            Some(Some(b)) => self
                .owner(id)
                .is_none_or(|o| b.fits(self.net(o).expect("an owner"))),
        };
        let deadline = match (deadline, self.deadline(id, now)) {
            (None, _) | (Some(_), None) => true,
            (Some(None), Some(_)) => false,
            (Some(Some((ns, on))), Some((left, was))) => {
                ns <= left && (on == OnDeadline::Kill || was == OnDeadline::Suspend)
            }
        };
        net && deadline
    }

    /// Cell `id`'s deadline clock, to change in place.
    fn clock(&mut self, id: u32) -> Option<&mut Clock> {
        let i = self.extras.binary_search_by_key(&id, |e| e.id).ok()?;
        Some(&mut self.extras[i].deadline.as_mut()?.clock)
    }

    /// Stops cell `id`'s deadline clock at `now`: it is suspended or made
    /// a template.
    pub fn pause(&mut self, id: u32, now: u64) {
        if let Some(c) = self.clock(id)
            && let Clock::At(at) = *c
        {
            *c = Clock::Left(at.saturating_sub(now));
        }
    }

    /// Starts cell `id`'s deadline clock again at `now` with the time it
    /// had left: it is resumed, or a copy of a template starts.
    pub fn resume(&mut self, id: u32, now: u64) {
        if let Some(c) = self.clock(id)
            && let Clock::Left(left) = *c
        {
            *c = Clock::At(now.saturating_add(left));
            let clock = *c;
            self.unseen.clock_set(clock);
        }
    }

    /// The earliest running deadline, if any.
    pub fn next_deadline(&self) -> Option<u64> {
        self.extras
            .iter()
            .filter_map(|e| match e.deadline?.clock {
                Clock::At(at) => Some(at),
                Clock::Left(_) => None,
            })
            .min()
    }

    /// The cells whose deadline is due at `now`, with their actions,
    /// outermost first. A cell inside the subtree of another due one is
    /// left out, its ancestor's action reaching it, and keeps its own
    /// deadline; the others' are removed.
    pub fn take_expired(&mut self, now: u64) -> Result<Vec<(u32, OnDeadline)>, Error> {
        let due = |e: &&Extra| matches!(e.deadline, Some(d) if matches!(d.clock, Clock::At(at) if at <= now));
        let count = self.extras.iter().filter(due).count();
        let (mut all, mut out) = (Vec::new(), Vec::new());
        reserve(&mut all, count)?;
        reserve(&mut out, count)?;
        // Nothing fails from here.
        let depth = |id: u32| self.get(id).map_or(0, |n| self.standing(n).depth);
        all.extend(self.extras.iter().filter(due).map(|e| (depth(e.id), e.id)));
        all.sort_unstable();
        for &(_, id) in &all {
            if !all.iter().any(|&(_, a)| self.is_ancestor(a, id)) {
                let on = self.extra(id).and_then(|e| e.deadline).expect("due").on;
                out.push((id, on));
            }
        }
        for &(id, _) in &out {
            self.change(id, |e| e.deadline = None);
        }
        Ok(out)
    }
}
