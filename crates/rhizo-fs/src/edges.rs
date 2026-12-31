//! Edge-triggered `epoll` entries (changes `report-edges-once` and
//! `report-socket-edges`): which were reported since the last change of a pipe
//! or an event counter, and since their socket's. A cell has
//! its list beside its tables, which its forks may share: noting one copies
//! nothing, and what a copy is told is no other's.

use super::*;

const EPOLLET: u32 = 1 << 31;

/// An entry: its instance, its descriptor and its description.
type Entry = (u32, Fd, u32);

/// One that was reported, and the [stamp](Tables::edge_stamp) it had then.
pub(crate) type Told = (Entry, u32);

/// The entries reported at `changes` ([`Tables::changes`]): once that moves,
/// each may have a new edge, so the list holds for that count alone. It is in
/// order, and no longer than a cell has descriptors: a call that looks at
/// many entries stays short. What does not fit is reported again.
#[derive(Debug, Default)]
pub(crate) struct Reported {
    changes: u64,
    entries: Vec<Told>,
}

impl Reported {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Tables {
    /// What tells a new edge of `e` from the one reported last, besides
    /// [`changes`](Self::changes): for a socket, what `socket` gives for it.
    /// `None` if `e` is level-triggered: it did not ask for edges, or it is of
    /// something that does not count them.
    pub fn edge_stamp(&self, e: &Interest, socket: &dyn Fn(u32) -> Option<u32>) -> Option<u32> {
        if e.events & EPOLLET == 0 {
            return None;
        }
        match self.descs[usize::from(e.desc)].as_ref()?.target {
            Target::Pipe(..) | Target::Event(_) => Some(0),
            Target::Socket(h) => socket(h),
            _ => None,
        }
    }

    /// What was noted as reported reached no process of a crew: all is reported
    /// again, and who waits looks again.
    pub fn tell_edges_again(&mut self) {
        self.changes += 1;
    }
}

impl Fs {
    /// Whether entry `e` of `epfd`, edge-triggered, was reported at `stamp` or
    /// a later one since anything changed: another process of a crew may have
    /// asked the socket after this one did, and taken the edge. Stamps wrap,
    /// so half of them are later than any one.
    pub fn edge_is_old(&self, epfd: Fd, e: &Interest, stamp: u32) -> bool {
        let (Some(lent), Ok(epoll)) = (&self.lent, self.epoll_of(epfd)) else {
            return false;
        };
        let r = &lent.reported;
        r.changes == self.changes()
            && (r.entries)
                .binary_search_by_key(&(epoll, e.fd(), e.desc.into()), |(e, _)| *e)
                .is_ok_and(|at| r.entries[at].1.wrapping_sub(stamp) as i32 >= 0)
    }

    /// Notes that entry `e` of `epfd`, edge-triggered, was reported as it was
    /// at `changes` and `stamp`. Without memory for it, it is reported again.
    pub fn edge_told(&mut self, epfd: Fd, e: &Interest, changes: u64, stamp: u32) {
        let Ok(epoll) = self.epoll_of(epfd) else {
            return;
        };
        let r = &mut self.lent.get_or_insert_default().reported;
        if r.changes != changes {
            *r = Reported {
                changes,
                entries: Vec::new(),
            };
        }
        let entry = (epoll, e.fd(), e.desc.into());
        match r.entries.binary_search_by_key(&entry, |(e, _)| *e) {
            Ok(at) => r.entries[at].1 = stamp,
            Err(at) if r.entries.len() < FD_MAX && r.entries.try_reserve(1).is_ok() => {
                r.entries.insert(at, (entry, stamp));
            }
            Err(_) => {}
        }
    }
}
