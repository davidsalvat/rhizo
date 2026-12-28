//! Network budgets on the card (design D2 of `add-budgets-v2`): a token
//! bucket per owner, in each direction at the same rate, and a limit of
//! connections open. Only sockets through the card are charged: loopback,
//! Unix sockets, channels and the kernel's network 0 never look here.
//! Time comes in through [`Net::poll_wire`], never read.

use super::*;
use rhizo_cap::{NetBudget, Tree};

/// What a network may move through the card: bytes per second in each
/// direction and TCP connections open; `u64::MAX` or `u32::MAX` is no
/// limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub bps: u64,
    pub conns: u32,
}

/// One frame: a bucket whose tokens fall short of it is starved until a
/// refill brings them back to it.
const FRAME: i64 = 1500;
const NS: u128 = 1_000_000_000;

/// A direction through the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Out = 0,
    In = 1,
}

/// The bucket of one owner.
#[derive(Debug)]
struct Bucket {
    /// The owner's network.
    owner: u32,
    budget: Budget,
    /// Tokens out and in: below zero after a datagram larger than what
    /// was left (a debt the refill pays first).
    tokens: [i64; 2],
    /// The time of the last refill (none before the first).
    last: Option<u64>,
    /// The directions a call found short since the last refill that
    /// brought them back.
    starved: [bool; 2],
}

impl Bucket {
    /// A full one.
    fn new(owner: u32, budget: Budget) -> Self {
        let mut k = Self {
            owner,
            budget,
            tokens: [0; 2],
            last: None,
            starved: [false; 2],
        };
        k.tokens = [k.depth(); 2];
        k
    }

    /// It has `budget` now, and no more tokens than its depth: whether that
    /// is another one.
    fn set(&mut self, budget: Budget) -> bool {
        let same = self.budget == budget;
        self.budget = budget;
        let depth = self.depth();
        for t in &mut self.tokens {
            *t = (*t).min(depth);
        }
        !same
    }

    /// 100 ms of traffic, at least one frame; nothing at a rate of 0.
    fn depth(&self) -> i64 {
        match self.budget.bps {
            0 => 0,
            bps => (bps / 10).clamp(FRAME as u64, i64::MAX as u64) as i64,
        }
    }

    fn limited(&self) -> bool {
        self.budget.bps != u64::MAX
    }
}

/// The buckets, and the cell tree above the networks, both sorted: a
/// network charges the nearest bucket at or above it.
#[derive(Debug, Default)]
pub(crate) struct Budgets {
    /// `(network, the one of its cell's parent)`, 0 for none: none while
    /// there is no bucket.
    nets: Vec<(u32, u32)>,
    buckets: Vec<Bucket>,
}

impl Budgets {
    pub(crate) const fn new() -> Self {
        Self {
            nets: Vec::new(),
            buckets: Vec::new(),
        }
    }

    /// Owner `owner`'s bucket now has `budget`. Whether that changed
    /// anything.
    fn bucket_for(&mut self, owner: u32, budget: Budget) -> bool {
        match self.buckets.binary_search_by_key(&owner, |k| k.owner) {
            Ok(i) => self.buckets[i].set(budget),
            Err(i) => {
                self.buckets.insert(i, Bucket::new(owner, budget));
                true
            }
        }
    }

    /// Network `net` is below `above` (0: a root's), with a bucket of its
    /// own if `budget`. Whether what a network there before charges may
    /// have changed.
    fn place(&mut self, net: u32, above: u32, budget: Option<Budget>) -> bool {
        let moved = match self.nets.binary_search_by_key(&net, |n| n.0) {
            Ok(i) => core::mem::replace(&mut self.nets[i].1, above) != above,
            Err(i) => {
                self.nets.insert(i, (net, above));
                false
            }
        };
        moved
            | match budget {
                Some(budget) => self.bucket_for(net, budget),
                None => self.drop_bucket(net),
            }
    }

    /// Network `net` is in the tree no more.
    fn remove(&mut self, net: u32) -> bool {
        if let Ok(i) = self.nets.binary_search_by_key(&net, |n| n.0) {
            self.nets.remove(i);
        }
        self.drop_bucket(net)
    }

    fn drop_bucket(&mut self, owner: u32) -> bool {
        let at = self.buckets.binary_search_by_key(&owner, |k| k.owner);
        at.is_ok_and(|i| {
            self.buckets.remove(i);
            true
        })
    }

    /// Follows the whole of `tree`, in one pass over it.
    fn follow_all(&mut self, tree: &Tree) -> bool {
        self.nets.clear();
        self.nets.extend(tree.iter().map(|n| (n.id(), n.parent())));
        let mut own = tree.own_nets().map(|(id, _)| id).peekable();
        let before = self.buckets.len();
        self.buckets.retain(|k| {
            while own.next_if(|&id| id < k.owner).is_some() {}
            own.next_if_eq(&k.owner).is_some()
        });
        let mut changed = self.buckets.len() != before;
        let known = self.buckets.len();
        for (id, left) in tree.own_nets() {
            let old = self.buckets[..known].binary_search_by_key(&id, |k| k.owner);
            changed |= match old {
                Ok(i) => self.buckets[i].set(left.into()),
                // At the end for now: one sort, not an insertion each.
                Err(_) => {
                    self.buckets.push(Bucket::new(id, left.into()));
                    true
                }
            };
        }
        self.buckets.sort_unstable_by_key(|k| k.owner);
        changed
    }
}

impl From<NetBudget> for Budget {
    fn from(b: NetBudget) -> Self {
        Self {
            bps: b.bps,
            conns: b.conns,
        }
    }
}

impl Net {
    /// Follows what changed in `tree` since the last call: the networks of
    /// the cells touched, whatever is below them. From here on each network
    /// charges the bucket of the nearest cell at or above its own with a
    /// budget, which holds what is left of that one beside those carved from
    /// it. A new bucket starts full; one that stays keeps its tokens, no more
    /// than its depth. No connection is reset: a limit of connections below
    /// those open refuses new ones until enough close. Waiters on card
    /// sockets look again only if what a network charges may have changed.
    pub fn follow_budgets(&mut self, tree: &mut Tree) {
        let touched = tree.take_touched();
        let b = &mut self.budgets;
        let mut changed = false;
        if !tree.has_nets() {
            changed = !b.buckets.is_empty();
            *b = Budgets::new();
        } else if touched.all {
            changed = b.follow_all(tree);
        } else {
            for id in touched.cells {
                changed |= match tree.get(id) {
                    Some(n) => b.place(id, n.parent(), tree.own_net(id).map(Budget::from)),
                    None => b.remove(id),
                };
            }
        }
        if changed {
            self.wake_nets(|_| true);
        }
    }

    /// Gives network `net`, below none, a bucket of its own, or none, with
    /// no tree to follow (benchmarks).
    pub fn set_budget(&mut self, net: u32, budget: Option<Budget>) {
        let b = &mut self.budgets;
        let changed = match budget {
            Some(_) => b.place(net, 0, budget),
            None => b.remove(net),
        };
        if changed {
            self.wake_nets(|_| true);
        }
    }

    /// The network whose bucket network `net` charges, and its budget.
    pub fn charged(&self, net: u32) -> Option<(u32, Budget)> {
        let k = &self.budgets.buckets[self.bucket(net)?];
        Some((k.owner, k.budget))
    }

    /// The bucket network `net` charges: one look for each cell up to it.
    fn bucket(&self, net: u32) -> Option<usize> {
        let b = &self.budgets;
        if b.buckets.is_empty() {
            return None;
        }
        let mut at = net;
        loop {
            if let Ok(i) = b.buckets.binary_search_by_key(&at, |k| k.owner) {
                return Some(i);
            }
            at = b.nets[b.nets.binary_search_by_key(&at, |n| n.0).ok()?].1;
        }
    }

    /// The bytes network `net` may move in `dir` now (`None`: no limit).
    pub fn tokens(&self, net: u32, dir: Dir) -> Option<i64> {
        let k = &self.budgets.buckets[self.bucket(net)?];
        k.limited().then_some(k.tokens[dir as usize])
    }

    /// Whether a datagram of `len` bytes passes in `dir`: when the bucket
    /// holds it, or as much as its depth (it then owes the rest).
    pub(crate) fn datagram_fits(&self, net: u32, dir: Dir, len: usize) -> bool {
        let Some(i) = self.bucket(net) else {
            return true;
        };
        let k = &self.budgets.buckets[i];
        let len = i64::try_from(len).unwrap_or(i64::MAX);
        !k.limited() || k.tokens[dir as usize] >= len.min(k.depth()).max(1)
    }

    /// Whether a datagram from the card passes in: the bucket holds a
    /// frame (or its depth), the most one is without IP fragments, so
    /// `poll` and `recv` agree.
    pub(crate) fn datagram_in_fits(&self, net: u32) -> bool {
        self.datagram_fits(net, Dir::In, FRAME as usize)
    }

    /// Network `net` moved `n` bytes in `dir`. A bucket left short of a
    /// frame is starved: `poll` may now hide the direction, and the refill
    /// that brings it back wakes the waiters.
    pub fn charge(&mut self, net: u32, dir: Dir, n: usize) {
        if let Some(i) = self.bucket(net) {
            let k = &mut self.budgets.buckets[i];
            let t = &mut k.tokens[dir as usize];
            *t = t.saturating_sub(i64::try_from(n).unwrap_or(i64::MAX));
            if *t < FRAME.min(k.depth()) {
                k.starved[dir as usize] = true;
            }
        }
    }

    /// A call of network `net` found too few tokens in `dir`: its waiters
    /// are woken once a refill brings a frame's worth back.
    pub(crate) fn starve(&mut self, net: u32, dir: Dir) {
        if let Some(i) = self.bucket(net) {
            self.budgets.buckets[i].starved[dir as usize] = true;
        }
    }

    /// Whether network `net` has all the connections through the card its
    /// bucket allows open.
    pub(crate) fn conns_full(&self, net: u32) -> bool {
        let Some(i) = self.bucket(net) else {
            return false;
        };
        let limit = self.budgets.buckets[i].budget.conns;
        if limit == u32::MAX {
            return false;
        }
        let open = self
            .sockets
            .iter()
            .flatten()
            .filter(|s| matches!(s.state, State::Wire { .. }) && self.bucket(s.net) == Some(i))
            .count();
        open >= limit as usize
    }

    /// The `poll` events `ev` of a connection through the card of network
    /// `net`, less the directions its bucket has no tokens for (an end of
    /// file stays readable).
    pub(crate) fn budget_events(&self, net: u32, ev: u32) -> u32 {
        let mut ev = ev;
        if self.tokens(net, Dir::Out).is_some_and(|t| t <= 0) {
            ev &= !OUT;
        }
        if ev & RDHUP == 0 && self.tokens(net, Dir::In).is_some_and(|t| t <= 0) {
            ev &= !IN;
        }
        ev
    }

    /// Refills every bucket for the time since the last refill, up to its
    /// depth, and wakes the waiters of a starved one that has a frame's
    /// worth again. Returns how long until a starved bucket has one.
    pub(crate) fn refill(&mut self, now: u64) -> Option<u64> {
        if self.budgets.buckets.is_empty() {
            return None;
        }
        let mut delay: Option<u64> = None;
        let mut fed = Vec::new();
        for k in &mut self.budgets.buckets {
            let last = *k.last.get_or_insert(now);
            if !k.limited() || k.budget.bps == 0 {
                continue;
            }
            let depth = k.depth();
            let bps = u128::from(k.budget.bps);
            let add = bps * u128::from(now.saturating_sub(last)) / NS;
            // The time that made `add`, so no fraction of a byte is lost.
            k.last = Some(last + (add * NS / bps) as u64);
            let add = i64::try_from(add).unwrap_or(i64::MAX);
            let mut woke = false;
            for d in 0..2 {
                let t = &mut k.tokens[d];
                *t = t.saturating_add(add).min(depth);
                if !k.starved[d] {
                    continue;
                }
                let short = FRAME.min(depth) - *t;
                if short <= 0 {
                    k.starved[d] = false;
                    woke = true;
                } else {
                    let ns = (short as u128 * NS).div_ceil(bps);
                    let ns = u64::try_from(ns).unwrap_or(u64::MAX);
                    delay = Some(delay.map_or(ns, |d| d.min(ns)));
                }
            }
            // A full bucket saves no time; one direction's still counts.
            if k.tokens == [depth; 2] {
                k.last = Some(now);
            }
            if woke {
                fed.push(k.owner);
            }
        }
        for owner in fed {
            self.wake_owner(owner);
        }
        delay
    }

    /// Wakes the waiters of the card sockets of the networks charging
    /// `owner`'s bucket.
    fn wake_owner(&mut self, owner: u32) {
        let charges = |n: u32| self.charged(n).is_some_and(|(o, _)| o == owner);
        let mut nets: Vec<u32> = (self.sockets.iter().flatten())
            .filter(|s| on_card(s) && charges(s.net))
            .map(|s| s.net)
            .collect();
        nets.sort_unstable();
        self.wake_nets(|n| nets.binary_search(&n).is_ok());
    }

    fn wake_nets(&mut self, mut charged: impl FnMut(u32) -> bool) {
        self.changes += 1;
        for s in self.sockets.iter_mut().flatten() {
            if on_card(s) && charged(s.net) {
                self.woken.append(&mut s.waiters);
            }
        }
    }
}

/// Whether `s` may go through the card.
fn on_card(s: &Socket) -> bool {
    matches!(s.state, State::Wire { .. }) || s.udp.is_some()
}
