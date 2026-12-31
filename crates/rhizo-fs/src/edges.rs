//! Edge-triggered `epoll` entries (change `report-edges-once`): which were
//! reported since the last change of a pipe or an event counter. A cell has
//! its list beside its tables, which its forks may share: noting one copies
//! nothing, and what a copy is told is no other's.

use super::*;

const EPOLLET: u32 = 1 << 31;

/// An entry: its instance, its descriptor and its description.
pub(crate) type Entry = (u32, Fd, u32);

/// The entries reported at `changes` ([`Tables::changes`]): once that moves,
/// each may have a new edge, so the list holds for that count alone. It is in
/// order, and no longer than a cell has descriptors: a call that looks at
/// many entries stays short. What does not fit is reported again.
#[derive(Debug, Default)]
pub(crate) struct Reported {
    changes: u64,
    entries: Vec<Entry>,
}

impl Reported {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Tables {
    /// Whether `e` asks for edges of something of this cell alone, which
    /// [`changes`](Self::changes) counts. Sockets stay level-triggered.
    fn asks_for_edges(&self, e: &Interest) -> bool {
        let target = (self.descs[usize::from(e.desc)].as_ref()).map(|d| d.target);
        e.events & EPOLLET != 0 && matches!(target, Some(Target::Pipe(..) | Target::Event(_)))
    }

    /// What was noted as reported reached no process of a crew: all is reported
    /// again, and who waits looks again.
    pub fn tell_edges_again(&mut self) {
        self.changes += 1;
    }
}

impl Fs {
    /// Whether entry `e` of `epfd` is edge-triggered and was reported since
    /// anything changed.
    pub fn edge_is_old(&self, epfd: Fd, e: &Interest) -> bool {
        let (Some(lent), Ok(epoll)) = (&self.lent, self.epoll_of(epfd)) else {
            return false;
        };
        let r = &lent.reported;
        r.changes == self.changes()
            && (r.entries)
                .binary_search(&(epoll, e.fd(), e.desc.into()))
                .is_ok()
            && self.asks_for_edges(e)
    }

    /// Notes that entry `e` of `epfd` was reported as it was at `changes`,
    /// if it is edge-triggered. Without memory for it, it is reported again.
    pub fn edge_told(&mut self, epfd: Fd, e: &Interest, changes: u64) {
        let Ok(epoll) = self.epoll_of(epfd) else {
            return;
        };
        if !self.asks_for_edges(e) {
            return;
        }
        let r = &mut self.lent.get_or_insert_default().reported;
        if r.changes != changes {
            *r = Reported {
                changes,
                entries: Vec::new(),
            };
        }
        let entry = (epoll, e.fd(), e.desc.into());
        if let Err(at) = r.entries.binary_search(&entry)
            && r.entries.len() < FD_MAX
            && r.entries.try_reserve(1).is_ok()
        {
            r.entries.insert(at, entry);
        }
    }
}
