//! Module policies (design D3 of `add-cell-modules`): which modules a cell
//! may add, within which budget, and who approves its sensitive adds.
//!
//! A policy is cell state, ordered by what it allows: a child's policy is
//! always [`within`](Policy::within) its parent's, and a policy that meets
//! another (a snapshot loaded under a new parent) is their
//! [`intersect`](Policy::intersect)ion. The empty policy
//! ([`Policy::default`]) allows nothing and is within every policy.

use crate::limits::MODULE_ENTRIES_MAX;
use crate::{Error, Label, alloc_point, reserve};
use alloc::sync::Arc;
use alloc::vec::Vec;

/// What all of a cell's modules may hold at once, carved from the cell's
/// limits when it is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// Modules alive at once.
    pub children: u32,
    pub memory: u64,
    /// CPU time over the cell's life, in nanoseconds.
    pub cpu_ns: u64,
    pub sockets: u32,
}

impl Budget {
    pub const ZERO: Self = Self {
        children: 0,
        memory: 0,
        cpu_ns: 0,
        sockets: 0,
    };

    /// Whether this budget is no larger than `other` in every part.
    pub fn within(&self, other: &Budget) -> bool {
        self.children <= other.children
            && self.memory <= other.memory
            && self.cpu_ns <= other.cpu_ns
            && self.sockets <= other.sockets
    }

    /// The budget as the tree's limits: modules alive at once count as
    /// descendants.
    pub(crate) fn as_limits(&self) -> crate::Limits {
        crate::Limits {
            memory: self.memory,
            cpu_ns: self.cpu_ns,
            sockets: self.sockets,
            cells: self.children,
        }
    }

    pub(crate) fn of_limits(l: crate::Limits) -> Self {
        Self {
            children: l.cells,
            memory: l.memory,
            cpu_ns: l.cpu_ns,
            sockets: l.sockets,
        }
    }

    /// The smaller of both in every part.
    pub fn meet(&self, other: &Budget) -> Budget {
        Budget {
            children: self.children.min(other.children),
            memory: self.memory.min(other.memory),
            cpu_ns: self.cpu_ns.min(other.cpu_ns),
            sockets: self.sockets.min(other.sockets),
        }
    }
}

/// Who answers a cell's adds that need approval (design D2). `Host` is
/// the stricter: a policy whose approver is the host keeps it for its
/// whole subtree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approver {
    /// The cell's parent, through its `approvals` channel.
    Parent,
    /// The operator, through the control protocol.
    Host,
}

/// The caps one entry puts on each module it allows, inside the budget
/// (`u64::MAX` and `u32::MAX`: no cap of its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub memory: u64,
    pub cpu_ns: u64,
    pub sockets: u32,
}

impl Caps {
    pub const NONE: Self = Self {
        memory: u64::MAX,
        cpu_ns: u64::MAX,
        sockets: u32::MAX,
    };

    fn within(&self, other: &Caps) -> bool {
        self.memory <= other.memory && self.cpu_ns <= other.cpu_ns && self.sockets <= other.sockets
    }

    fn meet(&self, other: &Caps) -> Caps {
        Caps {
            memory: self.memory.min(other.memory),
            cpu_ns: self.cpu_ns.min(other.cpu_ns),
            sockets: self.sockets.min(other.sockets),
        }
    }
}

/// One `[[allow]]` entry: a module, a version prefix and what adding it
/// takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub module: Label,
    /// A prefix of the module's version in whole dot-separated parts:
    /// `3.1` allows `3.1` and `3.1.4`, not `3.13`; empty allows any.
    pub version: Label,
    pub caps: Caps,
    /// Every add needs approval.
    pub ask: bool,
    /// Egress within the cell's needs no approval (`egress = "granted"`).
    pub egress_granted: bool,
    /// Modules the host loaded unsigned match this entry.
    pub unsigned: bool,
}

/// Whether `prefix` is `version` or a prefix of it in whole parts.
pub fn version_prefix(prefix: &[u8], version: &[u8]) -> bool {
    prefix.is_empty()
        || version
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest[0] == b'.')
}

impl Entry {
    /// Whether this entry allows `module` at `version`, loaded unsigned or
    /// not.
    pub fn matches(&self, module: &[u8], version: &[u8], unsigned: bool) -> bool {
        self.module.as_bytes() == module
            && version_prefix(self.version.as_bytes(), version)
            && (self.unsigned || !unsigned)
    }

    /// Whether every add this entry allows, `other` allows with no fewer
    /// approvals and no lower caps.
    pub fn within(&self, other: &Entry) -> bool {
        self.module == other.module
            && version_prefix(other.version.as_bytes(), self.version.as_bytes())
            && self.caps.within(&other.caps)
            && (self.ask || !other.ask)
            && (other.egress_granted || !self.egress_granted)
            && (other.unsigned || !self.unsigned)
    }

    /// The adds both entries allow, if any: one version prefix must extend
    /// the other.
    fn meet(&self, other: &Entry) -> Option<Entry> {
        if self.module != other.module {
            return None;
        }
        let (a, b) = (self.version.as_bytes(), other.version.as_bytes());
        let version = if version_prefix(a, b) {
            &other.version
        } else if version_prefix(b, a) {
            &self.version
        } else {
            return None;
        };
        Some(Entry {
            module: self.module.clone(),
            version: version.clone(),
            caps: self.caps.meet(&other.caps),
            ask: self.ask || other.ask,
            egress_granted: self.egress_granted && other.egress_granted,
            unsigned: self.unsigned && other.unsigned,
        })
    }
}

/// A cell's module policy: shared and immutable like an egress policy, at
/// most [`MODULE_ENTRIES_MAX`] entries. One word: the empty policy, which
/// nearly every cell has, holds nothing, so cells without modules pay
/// nothing for them (no allocation, no reference count, no comparison).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Policy(Option<Arc<Held>>);

/// What a policy other than the empty one holds.
#[derive(Debug, PartialEq, Eq)]
struct Held {
    budget: Budget,
    approver: Approver,
    entries: Vec<Entry>,
}

impl Policy {
    /// The empty policy: no entry, a zero budget, the host as approver.
    pub const EMPTY: Self = Self(None);

    /// The policy of `entries`, or [`Error::Invalid`] past
    /// [`MODULE_ENTRIES_MAX`].
    pub fn new(budget: Budget, approver: Approver, entries: &[Entry]) -> Result<Self, Error> {
        if entries.len() > MODULE_ENTRIES_MAX {
            return Err(Error::Invalid);
        }
        if budget == Budget::ZERO && approver == Approver::Host && entries.is_empty() {
            return Ok(Self::EMPTY);
        }
        let mut list = Vec::new();
        reserve(&mut list, entries.len())?;
        list.extend_from_slice(entries);
        alloc_point()?;
        Ok(Self(Some(Arc::new(Held {
            budget,
            approver,
            entries: list,
        }))))
    }

    /// This policy with `spent` of its budget's CPU time gone.
    pub(crate) fn less(&self, spent: u64) -> Result<Self, Error> {
        if spent == 0 {
            return Ok(self.clone());
        }
        let budget = Budget::of_limits(self.budget().as_limits().left(crate::tree::cpu(spent)));
        Self::new(budget, self.approver(), self.entries())
    }

    /// Whether this is the empty policy.
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub fn budget(&self) -> Budget {
        self.0.as_ref().map_or(Budget::ZERO, |h| h.budget)
    }

    pub fn approver(&self) -> Approver {
        self.0.as_ref().map_or(Approver::Host, |h| h.approver)
    }

    pub fn entries(&self) -> &[Entry] {
        self.0.as_ref().map_or(&[], |h| &h.entries)
    }

    /// Whether this policy allows nothing `other` does not: a budget no
    /// larger, the host as approver if `other` has it, and every entry
    /// within one of `other`'s.
    pub fn within(&self, other: &Policy) -> bool {
        self.is_empty()
            || self.budget().within(&other.budget())
                && (self.approver() == Approver::Host || other.approver() == Approver::Parent)
                && self
                    .entries()
                    .iter()
                    .all(|e| other.entries().iter().any(|wide| e.within(wide)))
    }

    /// What both policies allow, as a policy within both. A pairwise meet
    /// of two long lists that comes to more than [`MODULE_ENTRIES_MAX`]
    /// entries keeps the first ones, which narrows further and is safe.
    pub fn intersect(&self, other: &Policy) -> Result<Policy, Error> {
        let mut out: Vec<Entry> = Vec::new();
        reserve(&mut out, MODULE_ENTRIES_MAX)?;
        for a in self.entries() {
            for b in other.entries() {
                let Some(m) = a.meet(b) else { continue };
                if out.len() < MODULE_ENTRIES_MAX && !out.iter().any(|o| m.within(o)) {
                    out.retain(|o| !o.within(&m));
                    out.push(m);
                }
            }
        }
        let host = Approver::Host;
        let approver = if self.approver() == host || other.approver() == host {
            Approver::Host
        } else {
            Approver::Parent
        };
        Policy::new(self.budget().meet(&other.budget()), approver, &out)
    }
}
