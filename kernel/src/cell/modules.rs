//! Modules (spec `cell-modules`; design D1, D2 and D4 of
//! `add-cell-modules`, task 1.2): the kernel's module table, templates the
//! host registered under a name and a version, and the `add` request a
//! cell sends on its kernel endpoint with the `modules` right. An added
//! module is a copy of its template made a module child of the requester,
//! its limits carved from the requester's module budget, joined to it by a
//! channel: the requester's end at `chan/<label>`, the module's at
//! `chan/parent`, and the requester's control handle at `cell/<label>`.
//!
//! The kernel decides everything mechanically, in this order, each refusal
//! changing nothing: the requester's whitelist (`EACCES`), the module
//! table (`ENOENT`), the entry's caps and the module budget (`EDQUOT`),
//! and the module's egress within the requester's (`EACCES`). An add that
//! needs approval is refused with `EACCES` until approvals exist (task
//! 1.3).

use super::asks::*;
use super::*;
use rhizo_cap::modules::{Entry, version_prefix};
use rhizo_cap::{Egress, Error as CapError, Label, Limits, Rights, Spec};
use rhizo_control::cell::Add;
use rhizo_fs::{Kept, Place};

/// A module of the kernel's table (design D4): template `template`
/// registered by the host as `name` at `version`, with the egress its
/// manifest asks for and the least limits it runs in.
#[derive(Debug)]
pub(super) struct Module {
    name: Label,
    version: Label,
    unsigned: bool,
    template: u32,
    egress: Egress,
    min: Limits,
}

impl Host {
    /// Registers template `template` in the module table as module `name`
    /// at `version` (design D4: the host verified its signature, or loads
    /// it `unsigned`), asking for `egress` and running in at least `min`.
    /// Refused: `NotFound` if `template` is no template, `Invalid` for a
    /// name or version that is no label, `Exists` if the table holds that
    /// name at that version.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn load_module(
        &mut self,
        template: u32,
        name: &[u8],
        version: &[u8],
        unsigned: bool,
        egress: Egress,
        min: Limits,
    ) -> Result<(), CapError> {
        if !self.templates.iter().any(|(c, ..)| c.id == template) {
            return Err(CapError::NotFound);
        }
        let (name, version) = (Label::new(name)?, Label::new(version)?);
        if self
            .modules
            .iter()
            .any(|m| m.name == name && m.version == version)
        {
            return Err(CapError::Exists);
        }
        self.modules.push(Module {
            name,
            version,
            unsigned,
            template,
            egress,
            min,
        });
        Ok(())
    }

    /// Forgets the modules of template `id`, which is dropped.
    pub(super) fn forget_modules(&mut self, id: u32) {
        self.modules.retain(|m| m.template != id);
    }

    /// Answers `add` from `asked.cell` (design D2): the module child's
    /// number in the requester's domain. Refused, leaving nothing behind,
    /// as the module comment says, and `EINVAL` for an empty label,
    /// `EEXIST` for a label in use.
    pub(super) fn add_for(&mut self, by: u32, a: &Add) -> Result<u32, u16> {
        let name = label(&a.label)?;
        if name.as_bytes().is_empty() {
            return Err(EINVAL);
        }
        let cell = Place::Cell(name.as_bytes());
        let chan = Place::Chan(name.as_bytes());
        let (at_cell, at_chan) = (path(cell), path(chan));
        let used = |l: &mut Live| {
            let held = |p: &[u8]| l.fs.rhizo_entry(None, p).is_ok();
            held(&at_cell) || held(&at_chan)
        };
        match self.with_live(by, used) {
            Some(false) => {}
            Some(true) => return Err(EEXIST),
            None => return Err(ENOENT),
        }
        let tree = self.tree.get();
        let n = tree.get(by).ok_or(ENOENT)?;
        let (policy, root) = (n.modules(), n.is_root());
        // Whitelist: an entry for the module whose version and the one
        // asked for extend one another.
        let named = |e: &Entry| {
            e.module.as_bytes() == a.module.as_slice()
                && (version_prefix(e.version.as_bytes(), &a.version)
                    || version_prefix(&a.version, e.version.as_bytes()))
        };
        if !policy.entries().iter().any(named) {
            return Err(EACCES);
        }
        // Catalogue: the newest module loaded of that name, at a version
        // asked for, that an entry allows.
        let (m, entry) = self
            .modules
            .iter()
            .rev()
            .filter(|m| m.name.as_bytes() == a.module.as_slice())
            .filter(|m| version_prefix(&a.version, m.version.as_bytes()))
            .find_map(|m| {
                let e = policy
                    .entries()
                    .iter()
                    .find(|e| e.matches(m.name.as_bytes(), m.version.as_bytes(), m.unsigned))?;
                Some((m, e))
            })
            .ok_or(ENOENT)?;
        let asked = &a.limits;
        let limits = Limits {
            memory: asked.memory.max(m.min.memory),
            cpu_ns: asked.cpu_ns.max(m.min.cpu_ns),
            sockets: asked.sockets.max(m.min.sockets),
            cells: asked.cells.max(m.min.cells),
        };
        let caps = &entry.caps;
        if limits.memory > caps.memory
            || limits.cpu_ns > caps.cpu_ns
            || limits.sockets > caps.sockets
        {
            return Err(EDQUOT);
        }
        if !m.egress.within(n.egress()) {
            return Err(EACCES);
        }
        // Approval (task 1.3): an entry marked `ask`, or egress the entry
        // does not grant (a root's always goes to the operator).
        let egress = m.egress != Egress::None;
        if entry.ask || (egress && (root || !entry.egress_granted)) {
            return Err(EACCES);
        }
        let (template, spec) = (
            m.template,
            Spec {
                limits,
                egress: m.egress.clone(),
                label: name.clone(),
                ..Spec::default()
            },
        );
        let mut child = self.template_copy(by, template)?;
        if let Err(e) = self.enter_child(&mut child, by, spec, false, true) {
            self.discard(&child);
            return Err(cap_errno(e));
        }
        const ENDS: Rights = Rights::SEND.union(Rights::RECEIVE);
        let parent = Label::new(b"parent").expect("a label");
        let linked = self
            .bare_child(&mut child, by, Some(template))
            .and_then(|()| self.link_child(&mut child, by, &name, Some((ENDS, parent))));
        let mine = match linked {
            Ok(give) => give[0],
            Err(e) => {
                self.abandon(&child);
                return Err(e);
            }
        };
        let put = self.with_live(by, |l| l.fs.rhizo_put(chan, Kept::Socket(mine)));
        if put != Some(Ok(())) {
            with_net(|net| net.release(mine));
            let _ = self.with_live(by, |l| l.fs.rhizo_take(cell));
            self.abandon(&child);
            return Err(ENOMEM);
        }
        let (id, pid) = (child.cell.id, child.cell.pid);
        self.admit(|s| file(s, None, child));
        self.sync_networks(id);
        Ok(pid)
    }
}
