//! Network budgets and deadlines on the control kernel (change
//! `add-budgets-v2`, design D4, D5 and D7): the `limits` request's record
//! applied, a scoped client's narrowing checked, and expired deadlines
//! acted on as `suspend --tree` or `kill --tree` of the cell would.

use super::{Body, Error, Server};
use crate::audit::{self, Kind};
use crate::cell::now_ns;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_cap::{self as cap, NetBudget, OnDeadline};
use rhizo_control as wire;

fn net(b: wire::NetBudget) -> NetBudget {
    NetBudget {
        bps: b.bps,
        conns: b.conns,
    }
}

fn on(o: wire::OnDeadline) -> OnDeadline {
    match o {
        wire::OnDeadline::Suspend => OnDeadline::Suspend,
        wire::OnDeadline::Kill => OnDeadline::Kill,
    }
}

/// The tree's form of a request's record.
type Changes = (Option<Option<NetBudget>>, Option<Option<(u64, OnDeadline)>>);

fn changes(b: wire::Budgets) -> Changes {
    (
        b.net.map(|n| n.map(net)),
        b.deadline.map(|d| d.map(|(ns, o)| (ns, on(o)))),
    )
}

impl Server {
    /// Gives host cell `cell` the budget and deadline of `budgets`.
    pub(super) fn set_budgets(
        &mut self,
        cell: u32,
        budgets: wire::Budgets,
    ) -> Result<(), (Error, String)> {
        let (net, deadline) = changes(budgets);
        self.host
            .set_budgets(cell, net, deadline)
            .map_err(|e| match e {
                cap::Error::Budget => (
                    Error::Invalid,
                    String::from(
                        "the network budget does not fit its owner's beside the budgets \
                         carved from it, or no longer holds those carved below it",
                    ),
                ),
                e => super::tree::tree_error(e),
            })
    }

    /// Whether `budgets` only narrows host cell `cell`'s budget and
    /// deadline, as a client scoped to a subtree must.
    pub(super) fn narrows(&self, cell: u32, budgets: wire::Budgets) -> bool {
        let (net, deadline) = changes(budgets);
        self.host.tree().narrows(cell, net, deadline, now_ns())
    }

    /// Acts on the deadlines due: each expired cell's subtree is
    /// suspended or killed as `suspend --tree` or `kill --tree` would,
    /// and an `expired` record names the cell, the action and the cells
    /// it reached.
    pub(super) fn expire(&mut self) {
        if !crate::cell::deadline_due() {
            return;
        }
        for (cell, action) in self.host.expired(now_ns()) {
            let id = self.host_id(cell);
            let sub = self.host.tree().subtree(cell).unwrap_or_default();
            let ids: Vec<u32> = sub.iter().map(|&c| self.host_id(c)).collect();
            let (name, done) = match action {
                OnDeadline::Suspend => ("suspend", self.suspend_tree(id)),
                OnDeadline::Kill => ("kill", self.kill_tree(id)),
            };
            let reached = match done {
                Ok(Body::Cells(suspended)) => suspended,
                Ok(_) => ids,
                Err((_, why)) => {
                    audit::record(
                        Kind::Expired,
                        cell,
                        0,
                        format!("{name} cell {id} failed: {why}").as_bytes(),
                    );
                    continue;
                }
            };
            audit::record(
                Kind::Expired,
                cell,
                0,
                format!("{name} cell {id}, reaching {reached:?}").as_bytes(),
            );
        }
    }
}
