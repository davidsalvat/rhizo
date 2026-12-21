//! Network budgets on the card (design D2 of `add-budgets-v2`): a token
//! bucket per owner, in each direction at the same rate, and a limit of
//! connections open. Only sockets through the card are charged: loopback,
//! Unix sockets, channels and the kernel's network 0 never look here.
//! Time comes in through [`Net::poll_wire`], never read.

use super::*;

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
pub(crate) enum Dir {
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

/// The buckets and which network charges which, both sorted.
#[derive(Debug, Default)]
pub(crate) struct Budgets {
    /// `(network, owner)`.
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

    /// Owner `owner`'s bucket now has `budget`: a new one starts full, and
    /// one lowered keeps no more tokens than its depth.
    fn bucket_for(&mut self, owner: u32, budget: Budget) {
        match self.buckets.binary_search_by_key(&owner, |k| k.owner) {
            Ok(i) => {
                let k = &mut self.buckets[i];
                k.budget = budget;
                let depth = k.depth();
                for t in &mut k.tokens {
                    *t = (*t).min(depth);
                }
            }
            Err(i) => {
                let mut k = Bucket {
                    owner,
                    budget,
                    tokens: [0; 2],
                    last: None,
                    starved: [false; 2],
                };
                k.tokens = [k.depth(); 2];
                self.buckets.insert(i, k);
            }
        }
    }

    /// Drops the buckets no network charges any more.
    fn tidy(&mut self) {
        let mut owners: Vec<u32> = self.nets.iter().map(|&(_, o)| o).collect();
        owners.sort_unstable();
        self.buckets
            .retain(|b| owners.binary_search(&b.owner).is_ok());
    }
}

impl Net {
    /// Network `net` charges the bucket of `owner`'s network, whose budget
    /// is now `budget` (`None`: `net` is charged nowhere). A new bucket
    /// starts full; a lower budget keeps no more tokens than its depth.
    /// No connection is reset: a limit of connections below those open
    /// refuses new ones until enough close.
    pub fn set_budget(&mut self, net: u32, budget: Option<(u32, Budget)>) {
        let b = &mut self.budgets;
        b.nets.retain(|&(n, _)| n != net);
        if let Some((owner, budget)) = budget {
            let at = b.nets.partition_point(|&(n, _)| n < net);
            b.nets.insert(at, (net, owner));
            b.bucket_for(owner, budget);
        }
        b.tidy();
        // Waiters on a budget raised or gone look again.
        self.wake_budget(net);
    }

    /// Sets the whole table: `rows` are `(network, owner, budget)`, sorted
    /// by network, every network charging the owner's bucket with that
    /// budget; the networks not in it are charged nowhere. Buckets that
    /// stay keep their tokens, as [`set_budget`](Self::set_budget) keeps
    /// them. Waiters on card sockets look again only if something changed.
    pub fn set_budgets(&mut self, rows: &[(u32, u32, Budget)]) {
        let b = &mut self.budgets;
        let same = b.nets.len() == rows.len()
            && b.nets.iter().zip(rows).all(|(&(n, o), &(rn, ro, budget))| {
                (n, o) == (rn, ro)
                    && b.buckets
                        .binary_search_by_key(&o, |k| k.owner)
                        .is_ok_and(|i| b.buckets[i].budget == budget)
            });
        if same {
            return;
        }
        b.nets.clear();
        b.nets.extend(rows.iter().map(|&(n, o, _)| (n, o)));
        for &(_, owner, budget) in rows {
            b.bucket_for(owner, budget);
        }
        b.tidy();
        self.wake_nets(|_| true);
    }

    /// Network `net` is gone: it charges nothing.
    pub(crate) fn drop_budget(&mut self, net: u32) {
        if self.budgets.nets.is_empty() {
            return;
        }
        self.budgets.nets.retain(|&(n, _)| n != net);
        self.budgets.tidy();
    }

    /// The cell of network `old` was resumed as `new`: its rows follow,
    /// and a bucket it owns starts full (its tokens are not its state).
    pub(crate) fn rename_budget(&mut self, old: u32, new: u32) {
        let b = &mut self.budgets;
        if b.nets.is_empty() {
            return;
        }
        for (n, owner) in &mut b.nets {
            if *n == old {
                *n = new;
            }
            if *owner == old {
                *owner = new;
            }
        }
        b.nets.sort_unstable();
        for k in &mut b.buckets {
            if k.owner == old {
                k.owner = new;
                k.tokens = [k.depth(); 2];
                k.last = None;
            }
        }
        b.buckets.sort_unstable_by_key(|k| k.owner);
    }

    /// The bucket network `net` charges.
    fn bucket(&self, net: u32) -> Option<usize> {
        let b = &self.budgets;
        if b.nets.is_empty() {
            return None;
        }
        let i = b.nets.binary_search_by_key(&net, |&(n, _)| n).ok()?;
        let owner = b.nets[i].1;
        b.buckets.binary_search_by_key(&owner, |k| k.owner).ok()
    }

    /// The bytes network `net` may move in `dir` now (`None`: no limit).
    pub(crate) fn tokens(&self, net: u32, dir: Dir) -> Option<i64> {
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
    pub(crate) fn charge(&mut self, net: u32, dir: Dir, n: usize) {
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
                if *t == depth {
                    k.last = Some(now);
                }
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
            if woke {
                fed.push(k.owner);
            }
        }
        for owner in fed {
            self.wake_owner(owner);
        }
        delay
    }

    /// Wakes the waiters of the card sockets of the networks charging the
    /// bucket network `net` charges.
    fn wake_budget(&mut self, net: u32) {
        if let Some(i) = self.bucket(net) {
            self.wake_owner(self.budgets.buckets[i].owner);
        } else {
            self.wake_nets(|n| n == net);
        }
    }

    /// Wakes the waiters of the card sockets of the networks charging
    /// `owner`'s bucket.
    fn wake_owner(&mut self, owner: u32) {
        let nets: Vec<u32> = self
            .budgets
            .nets
            .iter()
            .filter(|&&(_, o)| o == owner)
            .map(|&(n, _)| n)
            .collect();
        self.wake_nets(|n| nets.binary_search(&n).is_ok());
    }

    fn wake_nets(&mut self, mut charged: impl FnMut(u32) -> bool) {
        self.changes += 1;
        for s in self.sockets.iter_mut().flatten() {
            if (matches!(s.state, State::Wire { .. }) || s.udp.is_some()) && charged(s.net) {
                self.woken.append(&mut s.waiters);
            }
        }
    }
}
