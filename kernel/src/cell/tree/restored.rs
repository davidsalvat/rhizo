//! Suspended cells in the tree, and those that come back.

use super::*;

impl Host {
    /// Records in `snapshot`, taken of cell `id`, its node's limits and
    /// policies (format version 11, spec `snapshots`, tree state).
    pub(in crate::cell) fn record_tree(&self, snapshot: &mut Snapshot, id: u32) {
        if let Some(spec) = self.tree.get().spec(id) {
            snapshot.set_tree(&spec);
        }
    }

    /// Records in `snapshot`, of suspended cell `id`, its node and quotas
    /// as they are now: limits and policies changed since the suspension
    /// reach the file a save exports (design D5 of `add-budgets-v2`).
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn record_suspended(&self, snapshot: &mut Snapshot, id: u32) {
        let Some(own) = self.tree.get().get(id).and(self.tree.get().own(id)) else {
            return;
        };
        self.record_tree(snapshot, id);
        snapshot.set_quota(Quota {
            memory: own.memory,
            cpu_ns: own.cpu_ns,
            sockets: own.sockets,
            ..snapshot.state().quota
        });
        if let Some(s) = self.suspended.iter().find(|s| s.id == id) {
            snapshot.set_cpu_used(s.cpu_ns);
        }
    }

    /// Places a cell restored from `snapshot`, not yet run: under the
    /// parent it had, in its domain, if it was suspended from this host; as
    /// a copy of the cell it was taken of (a template's snapshot), a
    /// sibling in its domain, if the host holds that cell;
    /// otherwise as the root of a new domain, with no authority from the
    /// bytes (spec `snapshots`, loaded snapshots hold no authority): egress
    /// and ceiling `none`, the empty module policy, limits within the
    /// quotas the host left it, no CPU set. Either way it is a copy and takes a new number (design
    /// D22), never the one the snapshot holds (1, its likeliest, when a
    /// version-10 file holds none). Its threads keep their identifiers.
    /// `false` if the tree has no room. `back`: the host holds it suspended,
    /// its record the last of [`suspended`](Host::suspended).
    pub(in crate::cell) fn enter_restored(
        &mut self,
        cell: &mut Cell,
        snapshot: &Snapshot,
        back: bool,
    ) -> bool {
        let origin = snapshot.origin();
        // A cell with a memory limit has it in its quota.
        let limited = cell.quota.memory != u64::MAX;
        let id = cell.id;
        let ready = match back {
            true => self.ready(1, true, move |h| Joins {
                to: h.joining(origin, 1),
                own: h.aside(origin) * FRAME_SIZE,
                ..Joins::ROOT
            }),
            false => Ok(None),
        };
        let Ok(ready) = ready else {
            return false;
        };
        if back
            && let Some((pid, domain)) = self.tree_mut(|t| {
                let n = t.rekey(origin, id);
                if n.is_some() {
                    signals::retarget(origin, id);
                }
                n
            })
        {
            // A lead's is its crew's.
            if !self.tree.get().has_procs(id) {
                cell.pid = pid.get();
            }
            cell.domain = domain;
            if let Some(s) = self.suspended.last().filter(|s| s.resized) {
                cell.cpu_ns = s.cpu_ns; // less, if it was moved
                let q = &mut cell.quota;
                (q.memory, q.cpu_ns, q.sockets) = self.own_quota(id);
            }
            self.rekey_shares(origin, id);
            self.reshare(ready, core::iter::empty());
            return true;
        }
        // A snapshot of a cell this host still holds (a template's) makes a
        // copy of it: a sibling in its domain (design D13).
        if origin != 0 && self.tree.get().get(origin).is_some() {
            if limited && !self.admits_copies(origin, 1, 0) {
                return false;
            }
            // Not `cell` itself in the closure: its address would escape,
            // and every resume would copy all of it to pass it on.
            let mut at = (0, 0);
            let entered = self.add_copies(origin, &[cell.id], &mut |_, pid, domain| {
                at = (pid, domain);
            });
            (cell.pid, cell.domain) = at;
            cell.cpu_ns = 0; // as a fork's
            if !entered {
                self.put_aside(0);
            } else if limited {
                cell.quota.memory = self.hold_copy(cell.id);
            } else if self.is_root(origin) {
                self.refresh_reserved();
            }
            return entered;
        }
        let empty = rhizo_cap::modules::Policy::EMPTY;
        let most = root_limits(&cell.quota);
        let Ok(spec) = snapshot.placed(&Egress::None, &Egress::None, &empty, most) else {
            return false;
        };
        let source = match snapshot.tree().pid {
            0 => 1,
            pid => pid,
        };
        let plain = crate::cell::shares::plain_root(&spec);
        let reserved = spec.limits.reservation() != Limits::ZERO;
        let capped = usize::from(spec.cpu_max != u32::MAX);
        let ready = self.ready(1, plain, move |_| Joins {
            capped,
            plain,
            ..Joins::ROOT
        });
        let Ok(ready) = ready else {
            return false;
        };
        if reserved && !self.admits_root(cell.id, spec.limits) {
            return false;
        }
        // The bytes say each limit twice: what the tree shows holds, and is
        // what was admitted.
        let q = &mut cell.quota;
        (q.memory, q.cpu_ns, q.sockets) =
            (spec.limits.memory, spec.limits.cpu_ns, spec.limits.sockets);
        let Ok(pid) = self.tree_mut(|t| t.add_root(cell.id, spec, source)) else {
            self.put_aside(0);
            return false;
        };
        (cell.pid, cell.domain) = (pid, cell.id);
        self.reshare(ready, [Told::Placed(cell.id)].into_iter());
        if reserved {
            self.refresh_reserved();
        }
        true
    }

    /// Whether cell `id` waits suspended.
    #[inline]
    pub(in crate::cell) fn is_suspended(&self, id: u32) -> bool {
        self.suspended.iter().any(|s| s.id == id)
    }

    /// Takes `cell`, just entered by [`enter_restored`] from a snapshot of
    /// cell `origin`, out of the tree again: suspended as it was, with what
    /// is set aside for it, or gone.
    ///
    /// [`enter_restored`]: Self::enter_restored
    pub(in crate::cell) fn leave_restored(&mut self, cell: &Cell, origin: u32) {
        if cell.domain == cell.id || self.tree.get().get(origin).is_some() {
            // A new root or a copy: what was set aside for it is its
            // parent's again, or nobody's.
            let parent = self.tree.get().get(cell.id).map_or(HOST, |n| n.parent());
            let _ = self.tree_mut(|t| t.end(cell.id, 0, &mut fresh_domain));
            let held = self.take_aside(cell.id).map_or(0, |m| m.end());
            let more = self.sync_up(parent) - held as i64;
            self.put_aside(more);
            self.refresh_reserved();
            if self.by_weight {
                self.end_told((cell.id, parent), (HOST, HOST), &Ended::default());
                self.reshare_ended();
            }
        } else {
            self.tree_mut(|t| {
                if t.rekey(cell.id, origin).is_some() {
                    signals::retarget(cell.id, origin);
                }
            });
            self.rekey_shares(cell.id, origin);
        }
    }

    /// Whether a snapshot of `bytes` may wait for `parent` beside those
    /// `waiting` ([`rhizo_cap::Tree::may_wait`]).
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn may_wait(
        &mut self,
        parent: u32,
        bytes: u64,
        waiting: impl Iterator<Item = (u32, u64)>,
    ) -> Result<(), rhizo_cap::Waits> {
        let used = self.usage(parent);
        self.tree.get().may_wait(parent, used, bytes, waiting)
    }

    /// A cell ended (`Ending::Suspended` excepted): applies its end to the
    /// tree once the host is between operations ([`settle`]).
    ///
    /// [`settle`]: Self::settle
    pub(in crate::cell) fn ended(&mut self, f: &Finished) {
        self.cell_left(f.id, f.ending);
        if f.ending != Ending::Suspended {
            self.ends.push(End {
                id: f.id,
                cpu_ns: f.cpu_ns,
                aside: f.aside.into(),
            });
        } else {
            memory::RESERVE.release(f.aside.into());
        }
    }

    /// The snapshot of a suspended cell is dropped (killed): its node ends,
    /// with its subtree.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn drop_snapshot(&mut self, snapshot: &Snapshot) {
        let origin = snapshot.origin();
        if let Some(at) = self.suspended.iter().position(|s| s.id == origin) {
            self.end_suspended(at);
            self.settle();
        }
    }

    /// Suspended cell `self.suspended[at]` ends: its handles and its
    /// network go as a live cell's do (the tree names a cell without
    /// children in no [`Ended::gone`](rhizo_cap::Ended)), and its node ends
    /// at the next [`settle`](Self::settle).
    pub(super) fn end_suspended(&mut self, at: usize) {
        let id = self.suspended[at].id;
        let (cpu_ns, aside) = self.drop_waiting(at);
        self.forget_signals(id);
        forget_network(id);
        self.cell_left(id, Ending::Killed);
        self.ends.push(End { id, cpu_ns, aside });
    }

    /// Makes root `id`, which has no children, a child of `parent` with
    /// `spec` (the host's placement of a cell it made, spec
    /// `cell-hierarchy`): its limits are carved from the parent's free
    /// budget, its egress must be within the parent's, and it takes a
    /// number in the parent's domain. Refused, changing nothing, unless the
    /// host asks: a root is no cell's to move.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn adopt(&mut self, id: u32, parent: u32, spec: Spec, by: Actor) -> Result<(), TreeError> {
        let n = self.tree.get().get(id).ok_or(TreeError::NotFound)?;
        if by != Actor::Host {
            return Err(TreeError::Denied);
        }
        if self.tree.get().get(parent).is_none() {
            return Err(TreeError::NotFound);
        }
        if !n.is_root() {
            return Err(TreeError::Invalid);
        }
        self.place(id, parent, spec, 0)
    }
}
