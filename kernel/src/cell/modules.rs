//! Modules (spec `cell-modules`; design D1, D2 and D4 of
//! `add-cell-modules`, task 1.2): the kernel's module table, templates the
//! host registered under a name and a version, and the `add` request a
//! cell sends on its kernel endpoint with the `modules` right. An added
//! module is a copy of its template made a module child of the requester,
//! its limits carved from the requester's module budget, joined to it by a
//! channel: the requester's end at `chan/<label>`, the module's at
//! `chan/parent`, and the requester's control handle at `cell/<label>`.
//! The module gets a kernel endpoint with the `modules` right only and an
//! empty policy (design D3a, task 1.3a): it asks its agent for more,
//! unless the add delegates it a policy, whose budget comes on top of its
//! limits and whose adds make the agent's grandchildren under the same
//! rules.
//!
//! The kernel decides everything mechanically, in this order, each refusal
//! changing nothing: the requester's whitelist (`EACCES`), the module
//! table (`ENOENT`), the entry's caps (`EDQUOT`), the module's egress
//! within the requester's (`EACCES`), then the module budget, the
//! delegation's slice included (`EDQUOT`), and the delegation within the
//! requester's policy (`EACCES`).
//!
//! An add that needs approval waits for its approver (task 1.3): the
//! operator for a root and for a policy naming the host, or else the
//! parent, which receives [`Approval`] messages on the channel it asked
//! for at `/run/rhizo/approvals` and answers with `answer` requests. A
//! cell has at most one add waiting (`EBUSY`); it is refused when denied
//! (`EACCES`), at its deadline (`ETIMEDOUT`), when its approver's channel
//! goes or when it is suspended (`ECANCELED`), and an approved add is
//! checked again and made as any other.
//!
//! A cell may also ask the operator for a module the table lacks (design
//! D5, task 3.2b): a `lockfile` request, kept until the host takes it
//! (`module requests`), one per cell (`EBUSY`), its bytes counted against
//! the cell's memory meanwhile, audited, and dropped when the cell ends or
//! is suspended.
//!
//! A delta file (design D4, task 2.3) loads against the module its base
//! digest names: its base page records share that module's template's
//! frames, public since the module was loaded ([`Host::read_snapshot`]).

use super::asks::*;
use super::*;
use crate::audit::{Recorder, caused};
use alloc::string::String;
use core::fmt::Write as _;
use rhizo_cap::HOST;
use rhizo_cap::modules::{Approver, Budget, Caps, Entry, Policy, version_prefix};
use rhizo_cap::{Egress, Error as CapError, Label, Limits, Rights, Spec};
use rhizo_control::ModuleRequest;
use rhizo_control::audit::Kind;
use rhizo_control::cell::{
    Add, Approval, CellReply, Grants, LOCKFILE_MAX, Modules, allow, kernel, lockfiles_taken,
};
use rhizo_fs::{Kept, Place};
use rhizo_snapshot::FormatError;

/// A module of the kernel's table (design D4): template `template`
/// registered by the host as `name` at `version`, its file's digest
/// `digest`, with the egress its manifest asks for and the least limits
/// it runs in; or a file-only module (`files`, template 0, which no cell
/// is), and nothing else.
#[derive(Debug)]
pub(super) struct Module {
    /// Which load it is, a number no other load has: what an approval is
    /// of.
    load: u64,
    name: Label,
    version: Label,
    digest: [u8; 64],
    unsigned: bool,
    template: u32,
    egress: Egress,
    min: Limits,
    files: Option<Box<Files>>,
    /// The module children made of it and alive when this was last
    /// looked at: a file-only module for this one goes into them.
    children: Vec<u32>,
}

/// A file-only module (design D1, task 1.5): its files, given as a
/// snapshot view, and the module whose children they are for (`None`:
/// the requester).
#[derive(Debug)]
struct Files {
    view: rhizo_fs::Subtree,
    into: Option<Label>,
}

/// The module is no longer the one that was approved.
const ESTALE: u16 = 116;

/// Modules loaded so far.
static LOADS: AtomicU64 = AtomicU64::new(0);

/// How long an add waits for its approver by default: 10 minutes.
const WAIT_NS: u64 = 600_000_000_000;

/// Adds waiting for their approver, the cells receiving their children's
/// (design D2), and the lockfiles cells asked for modules with (design
/// D5): made at the first of any.
#[derive(Debug)]
pub(super) struct Approvals {
    /// Each cell receiving its children's requests, and the kernel's
    /// socket on the other end of its `approvals` channel.
    approvers: Vec<(u32, u32)>,
    pending: Vec<Pending>,
    /// Lockfiles waiting for the host: each one's number, asker and bytes.
    lockfiles: Vec<ModuleRequest>,
    /// The number of the next approval request or lockfile.
    next: u32,
    /// How long an add waits, from when it asked.
    wait_ns: u64,
}

/// One add waiting for its approver.
#[derive(Debug)]
struct Pending {
    id: u32,
    /// The requester, and the identifier of its `add` request.
    cell: u32,
    request: u32,
    add: Add,
    /// The approving parent, or `HOST` for the operator.
    approver: u32,
    /// The kernel's time when it asked: it is refused once it has waited
    /// [`Approvals::wait_ns`].
    asked: u64,
    /// What the approver is shown (the requester as the kernel numbers
    /// it).
    approval: Approval,
    /// The load of the module it is shown ([`Module::load`]).
    load: u64,
}

/// Why an add is not made now.
pub(super) enum Refused {
    No(u16),
    /// It waits for approval of what it would be, from this load of the
    /// module.
    Ask(Box<Approval>, u64),
}

impl From<u16> for Refused {
    fn from(e: u16) -> Self {
        Refused::No(e)
    }
}

impl Host {
    /// Registers template `template` in the module table as module `name`
    /// at `version`, the BLAKE2b-512 of its file being `digest` (design D4:
    /// the host verified its signature, or loads it `unsigned`), asking for
    /// `egress` and running in at least `min`, and publishes it.
    /// Refused: `NotFound` if `template` is no template, `Invalid` for a
    /// name or version that is no label, `Exists` if the table holds that
    /// name at that version.
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    #[allow(clippy::too_many_arguments)]
    pub fn load_module(
        &mut self,
        template: u32,
        name: &[u8],
        version: &[u8],
        digest: &[u8; 64],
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
        // A loaded module is published (design D1, D21 of
        // `add-cell-hierarchy`): copies in every domain share its frames,
        // and its files' pages are loaded now, not at a copy's faults. The
        // host attests it holds no secret: it verified who approved it, or
        // loads it unsigned on purpose (design D4 and D5).
        self.publish(template, true)
            .map_err(|_| CapError::NotFound)?;
        self.modules.push(Module {
            load: LOADS.fetch_add(1, Ordering::Relaxed),
            name,
            version,
            digest: *digest,
            unsigned,
            template,
            egress,
            min,
            files: None,
            children: Vec::new(),
        });
        Ok(())
    }

    /// Registers `files` (the whole tree) in the module table as the
    /// file-only module `name` at `version` (design D1, task 1.5), for
    /// the requester or, with `into`, for its module children of the
    /// module of that name. Refused: `Invalid` for a name, version or
    /// `into` that is no label, `Exists` if the table holds that name at
    /// that version.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn load_file_module(
        &mut self,
        files: &Fs,
        name: &[u8],
        version: &[u8],
        unsigned: bool,
        into: Option<&[u8]>,
    ) -> Result<(), CapError> {
        let (name, version) = (Label::new(name)?, Label::new(version)?);
        let into = into.map(Label::new).transpose()?;
        if self
            .modules
            .iter()
            .any(|m| m.name == name && m.version == version)
        {
            return Err(CapError::Exists);
        }
        let view = files.snapshot(b"/").map_err(|_| CapError::Invalid)?;
        self.modules.push(Module {
            load: LOADS.fetch_add(1, Ordering::Relaxed),
            name,
            version,
            digest: [0; 64],
            unsigned,
            template: 0,
            egress: Egress::None,
            min: Limits {
                memory: 0,
                cpu_ns: 0,
                sockets: 0,
                cells: 0,
            },
            files: Some(Box::new(Files { view, into })),
            children: Vec::new(),
        });
        Ok(())
    }

    /// Mounts file-only module `name`'s `files` read-only at
    /// `/opt/modules/<name>` in cell `by`, or in each of its module
    /// children of the module `files` are for (`ENOENT` if it has none):
    /// `EEXIST` if one holds something there.
    fn mount_files(&mut self, by: u32, name: &Label, files: &Files) -> Result<(), u16> {
        let into: Vec<u32> = match &files.into {
            None => alloc::vec![by],
            Some(module) => {
                let tree = self.tree.get();
                let mut into = Vec::new();
                for m in self.modules.iter_mut().filter(|m| m.name == *module) {
                    m.children.retain(|&c| tree.get(c).is_some());
                    let mine = m.children.iter().copied();
                    into.extend(mine.filter(|&c| tree.get(c).is_some_and(|n| n.parent() == by)));
                }
                into
            }
        };
        if into.is_empty() {
            return Err(ENOENT);
        }
        let mut at = b"/opt/modules/".to_vec();
        at.extend_from_slice(name.as_bytes());
        for cell in into {
            for dir in [&b"/opt"[..], b"/opt/modules"] {
                match self.change_files(cell, |l| l.fs.mkdir(None, dir)) {
                    Some(Ok(()) | Err(rhizo_fs::Error::Exists)) => {}
                    Some(Err(e)) => return Err(fs_errno(e)),
                    None => return Err(ENOENT),
                }
            }
            self.change_files(cell, |l| l.fs.mount_snapshot(&at, &files.view))
                .ok_or(ENOENT)?
                .map_err(fs_errno)?;
        }
        Ok(())
    }

    /// Validates `bytes`, an exported snapshot, as [`Snapshot::from_bytes`]
    /// does; a delta file (design D4) loads against the loaded module
    /// whose file has the base digest it names, published, its base page
    /// records sharing that module's template's frames. Refused `NoBase`
    /// when no such module is loaded, and `NoMemory` when the kernel has no
    /// room for what decoding copies ([`Snapshot::decode_room`]): its
    /// files, as they are checked and again as they are restored, or the
    /// whole file of the previous version, as it is upgraded.
    #[cfg(feature = "ktest")]
    pub fn read_snapshot(&self, bytes: Vec<u8>) -> Result<Snapshot, FormatError> {
        self.read_summed(bytes, None)
    }

    /// [`read_snapshot`](Self::read_snapshot) of a file whose checksum is
    /// known ([`Snapshot::from_summed`]).
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    pub(super) fn read_summed(
        &self,
        bytes: Vec<u8>,
        sum: Option<u32>,
    ) -> Result<Snapshot, FormatError> {
        if !cells_may_take(Snapshot::decode_room(&bytes)) {
            return Err(FormatError::NoMemory);
        }
        let base = |digest: &[u8; 64]| {
            let m = self.modules.iter().find(|m| {
                m.digest == *digest && m.template != 0 && self.is_published(m.template)
            })?;
            let (cell, ..) = self.templates.iter().find(|(c, ..)| c.id == m.template)?;
            Some(BaseTemplate(PageTable::from_root(cell.root)))
        };
        Snapshot::from_summed(
            bytes,
            sum,
            user::MACHINE,
            crate::arch::mem::crc32c,
            base,
            release_frame,
        )
    }

    /// Puts beside each cell of `cells`, in rising order, which module of
    /// the table it is a child of ([`module_name`](Self::module_name)).
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn modules_of(&self, cells: &mut [(u32, Option<usize>)]) {
        for (i, m) in self.modules.iter().enumerate() {
            for c in &m.children {
                if let Ok(at) = cells.binary_search_by_key(c, |x| x.0) {
                    cells[at].1 = Some(i);
                }
            }
        }
    }

    /// The name of a module of the table; `module` for one that left it.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn module_name(&self, module: Option<usize>) -> &[u8] {
        let m = module.and_then(|i| self.modules.get(i));
        m.map_or(b"module", |m| m.name.as_bytes())
    }

    /// The module table (task 2.2): each module with its children alive,
    /// by the kernel's identifiers (template 0: a file-only module).
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn module_table(&mut self) -> Vec<rhizo_control::ModuleInfo> {
        let tree = self.tree.get();
        self.modules
            .iter_mut()
            .map(|m| {
                m.children.retain(|&c| tree.get(c).is_some());
                rhizo_control::ModuleInfo {
                    name: m.name.as_bytes().to_vec(),
                    version: m.version.as_bytes().to_vec(),
                    digest: m.digest,
                    unsigned: m.unsigned,
                    template: m.template,
                    children: m.children.clone(),
                }
            })
            .collect()
    }

    /// Drops module `name` at `version` from the table (task 2.2, design
    /// D4a): no add makes it again, and a delta file no longer loads
    /// against it; its children live on. Returns its template if no other
    /// module uses it (0: one does, or files only), and its children
    /// alive; `None` if the table holds no such module.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn unload_module(&mut self, name: &[u8], version: &[u8]) -> Option<(u32, Vec<u32>)> {
        let at = self
            .modules
            .iter()
            .position(|m| m.name.as_bytes() == name && m.version.as_bytes() == version)?;
        let m = self.modules.remove(at);
        let tree = self.tree.get();
        let children = m.children.into_iter().filter(|&c| tree.get(c).is_some());
        let shared = self.modules.iter().any(|o| o.template == m.template);
        Some((if shared { 0 } else { m.template }, children.collect()))
    }

    /// Gives cell `id`, which the host is starting (`run --modules`, task
    /// 2.2), module policy `policy` and a kernel endpoint with the
    /// `modules` right, before it first runs. Refused: `Invalid` for a
    /// policy whose labels are no labels or with too many entries, as the
    /// tree refuses the policy, and as [`Host::grant_kernel`] refuses.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn give_modules(&mut self, id: u32, policy: &Modules) -> Result<(), CapError> {
        let policy = delegation(policy).map_err(|_| CapError::Invalid)?;
        self.set_modules(id, policy)?;
        self.grant_kernel(id, kernel::MODULES).map(|_| ())
    }

    /// Forgets the modules of template `id`, which is dropped.
    pub(super) fn forget_modules(&mut self, id: u32) {
        self.modules.retain(|m| m.template != id);
    }

    /// Makes the module child `a` asks of cell `by` (design D2), approved
    /// already when `shown` is the add that was: its number in the
    /// requester's domain.
    /// Refused, leaving nothing behind, as the module comment says, and
    /// `EINVAL` for an empty label, `EEXIST` for a label in use, `ESTALE`
    /// if the module, or what the child opens of the deny floor, is no
    /// longer what was approved; an add
    /// that needs approval and has none is refused with what the approver
    /// is to be shown.
    fn add_for(&mut self, by: u32, a: &Add, shown: Option<&Pending>) -> Result<u32, Refused> {
        let name = label(&a.label)?;
        if name.as_bytes().is_empty() {
            return Err(EINVAL.into());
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
            Some(true) => return Err(EEXIST.into()),
            None => return Err(ENOENT.into()),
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
            return Err(EACCES.into());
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
        if shown.is_some_and(|p| p.load != m.load) {
            return Err(ESTALE.into());
        }
        let asked = &a.limits;
        let limits = Limits {
            memory: asked.memory.max(m.min.memory),
            cpu_ns: asked.cpu_ns.max(m.min.cpu_ns),
            sockets: asked.sockets.max(m.min.sockets),
            cells: asked.cells.max(m.min.cells),
        };
        // A module of files alone makes no cell.
        if m.files.is_none() {
            can_run(limits, true)?;
        }
        let caps = &entry.caps;
        if limits.memory > caps.memory
            || limits.cpu_ns > caps.cpu_ns
            || limits.sockets > caps.sockets
        {
            return Err(EDQUOT.into());
        }
        if !m.egress.within(n.egress()) {
            return Err(EACCES.into());
        }
        // A delegation: its slice on top of the module's limits, all from
        // what is left of the module budget, and its policy within the
        // requester's (design D3a), checked before anyone is asked.
        let (limits, delegated) = match &a.delegate {
            None => (limits, Policy::EMPTY),
            // Files take no policy: they make no child (design D1).
            Some(_) if m.files.is_some() => return Err(EINVAL.into()),
            Some(d) => {
                let delegated = delegation(d)?;
                let limits = with_slice(limits, delegated.budget());
                let charge = Budget {
                    children: limits.cells.saturating_add(1),
                    memory: limits.memory,
                    cpu_ns: limits.cpu_ns,
                    sockets: limits.sockets,
                };
                let left = tree.modules_left(by).ok_or(ENOENT)?;
                if !charge.within(&left) {
                    return Err(EDQUOT.into());
                }
                if !delegated.within(policy) {
                    return Err(EACCES.into());
                }
                // The operator answers what it asks for, whatever the
                // delegation names: a cell never approves what its own
                // policy has it ask someone else for.
                let entries = delegated.entries();
                let kept = Policy::new(delegated.budget(), Approver::Host, entries);
                (limits, kept.map_err(cap_errno)?)
            }
        };
        // Approval: an entry marked `ask`, or egress the entry does not
        // grant (a root's always goes to the operator).
        let egress = m.egress != Egress::None;
        // As the child will hold it, with what its parent opens of the
        // floor (design D3 of `floor-openings-per-cell`).
        let given = || -> Result<_, u16> {
            let given = m.egress.clone().opened_by(n.egress());
            Ok(wire_egress(&given.map_err(cap_errno)?))
        };
        if let Some(p) = shown
            && p.approval.egress != given()?
        {
            return Err(ESTALE.into());
        }
        if shown.is_none() && (entry.ask || (egress && (root || !entry.egress_granted))) {
            // The figures charged and the policy given (design D1 of
            // `show-whole-approvals`); files take nothing of the budget.
            let grants = Grants {
                digest: m.digest,
                unsigned: m.unsigned,
                limits: match m.files {
                    None => wire_limits(limits),
                    Some(_) => wire_limits(Limits::ZERO),
                },
                files: (m.files.as_ref()).map(|f| {
                    f.into
                        .as_ref()
                        .map_or(Vec::new(), |l| l.as_bytes().to_vec())
                }),
                delegate: wire_modules(&delegated),
            };
            let approval = Approval {
                cell: by,
                label: a.label.clone(),
                module: m.name.as_bytes().to_vec(),
                version: m.version.as_bytes().to_vec(),
                egress: given()?,
                grants,
            };
            return Err(Refused::Ask(Box::new(approval), m.load));
        }
        if let Some(files) = &m.files {
            // Files only: no child, nothing of the budget (design D1).
            let (name, files) = (
                m.name.clone(),
                Box::new(Files {
                    view: files.view.clone(),
                    into: files.into.clone(),
                }),
            );
            self.mount_files(by, &name, &files)?;
            return Ok(0);
        }
        let (template, spec) = (
            m.template,
            Spec {
                limits,
                egress: m.egress.clone(),
                label: name.clone(),
                modules: delegated,
                ..Spec::default()
            },
        );
        let made = self.taking_id(by, |h| h.template_copy(by, template));
        let mut child = made.map_err(cap_errno)??;
        if let Err(e) = self.enter_child(&mut child, by, spec, false, true) {
            self.discard(&child);
            return Err(cap_errno(e).into());
        }
        // Handles move on it both ways: the agent passes its module what
        // it chose to give it (design D3a).
        const ENDS: Rights = Rights::SEND.union(Rights::RECEIVE).union(Rights::CARRY);
        let parent = Label::new(b"parent").expect("a label");
        // A kernel endpoint with the `modules` right only, under the empty
        // policy a module child gets (design D3a): it asks its agent for
        // anything more.
        let linked = self
            .bare_child(&mut child, by, Some(template))
            .and_then(|()| self.give(&mut child, by, &[], kernel::MODULES))
            .and_then(|()| self.link_child(&mut child, by, &name, Some((ENDS, parent))));
        let mine = match linked {
            Ok(give) => give[0],
            Err(e) => {
                self.abandon(&child);
                return Err(e.into());
            }
        };
        let put = self.change_files(by, |l| l.fs.rhizo_put(chan, Kept::Socket(mine)));
        if put != Some(Ok(())) {
            with_net(|net| net.release(mine));
            let _ = self.change_files(by, |l| l.fs.rhizo_take(cell));
            self.abandon(&child);
            return Err(ENOMEM.into());
        }
        let (id, pid) = (child.cell.id, child.cell.pid);
        let tree = self.tree.get();
        for m in self.modules.iter_mut().filter(|m| m.template == template) {
            m.children.retain(|&c| tree.get(c).is_some());
            m.children.push(id);
        }
        if let Some(d) = &a.delegate {
            delegated_to(by, a, d);
        }
        self.admit(|s| file(s, None, child));
        self.sync_networks(id);
        Ok(pid)
    }

    /// Answers `add` `request` from cell `by`: the module child's number,
    /// the error number that refused it, or [`WAITS`] while it waits for
    /// its approver: the operator for a root or a policy naming the host,
    /// else the parent through its `approvals` channel, shown it once it
    /// asks for one if it has none yet. One add waits per cell (`EBUSY`).
    #[inline(never)]
    pub(super) fn request_add(&mut self, by: u32, request: u32, a: &Add) -> Result<u32, u16> {
        let (mut approval, load) = match self.add_for(by, a, None) {
            Ok(pid) => return Ok(pid),
            Err(Refused::No(EACCES)) => {
                refused(by, a);
                return Err(EACCES);
            }
            Err(Refused::No(e)) => return Err(e),
            Err(Refused::Ask(approval, load)) => (*approval, load),
        };
        if self
            .approvals
            .as_ref()
            .is_some_and(|x| x.pending.iter().any(|p| p.cell == by))
        {
            return Err(EBUSY);
        }
        let n = self.tree.get().get(by).ok_or(ENOENT)?;
        let approver = match (n.is_root(), n.modules().approver()) {
            (true, _) | (_, rhizo_cap::modules::Approver::Host) => HOST,
            (false, rhizo_cap::modules::Approver::Parent) => n.parent(),
        };
        approval.cell = by;
        let x = self.approvals_mut();
        let p = Pending {
            id: x.next,
            cell: by,
            request,
            add: a.clone(),
            approver,
            asked: now_ns(),
            approval,
            load,
        };
        // A parent that has not asked for its channel yet is shown the add
        // when it asks.
        let socket = x.approvers.iter().find(|a| a.0 == approver).map(|a| a.1);
        if let Some(socket) = socket {
            self.show(socket, &p)?;
        }
        audit(caused, Kind::Asked, &p, "waits");
        let x = self.approvals_mut();
        x.next = x.next.wrapping_add(1).max(1);
        x.pending.push(p);
        Err(WAITS)
    }

    /// Gives cell `by` an `approvals` channel (design D2): its end, which
    /// it reads, at `/run/rhizo/approvals`, the kernel's sending its
    /// children's approval requests. `EEXIST` while it has one; one left
    /// from before a suspend, whose other end is gone, is replaced.
    #[inline(never)]
    pub(super) fn approvals_for(&mut self, by: u32) -> Result<(), u16> {
        if self
            .approvals
            .as_ref()
            .is_some_and(|x| x.approvers.iter().any(|a| a.0 == by))
        {
            return Err(EEXIST);
        }
        match self.change_files(by, |l| l.fs.rhizo_take(Place::Approvals)) {
            Some(Ok(Kept::Socket(old))) => with_net(|net| net.release(old)),
            Some(Err(rhizo_fs::Error::NoMemory)) => return Err(ENOMEM),
            _ => {}
        }
        let made = self.with_handles(|net, tree, grants| {
            let ch = net
                .channels_mut()
                .create(tree, rhizo_cap::Actor::Host, &|_| Limits::ZERO)
                .map_err(cap_errno)?;
            let [mine, kernels] = rhizo_cap::Channels::endpoints(ch);
            let ask = rhizo_cap::Ask {
                rights: Rights::RECEIVE,
                holder: by,
                label: Label::new(b"approvals").expect("a label"),
                ..rhizo_cap::Ask::default()
            };
            let object = rhizo_cap::Object::Endpoint(mine);
            let made = grants
                .grant(tree, net.channels(), rhizo_cap::Actor::Host, object, ask)
                .map_err(cap_errno)
                .and_then(|g| match net.endpoint(mine, g, Rights::RECEIVE) {
                    Ok(s) => match net.endpoint(kernels, u32::MAX, Rights::SEND) {
                        Ok(k) => Ok((g, s, k)),
                        Err(_) => {
                            undo_ends(net, tree, grants, &[(g, s)]);
                            Err(ENOMEM)
                        }
                    },
                    Err(_) => {
                        let _ = grants.revoke(tree, rhizo_cap::Actor::Host, g, &mut |_, _| {});
                        Err(ENOMEM)
                    }
                });
            if made.is_err() {
                net.drop_channel(ch);
            }
            made
        })?;
        let (g, s, k) = made;
        let put = self.change_files(by, |l| l.fs.rhizo_put(Place::Approvals, Kept::Socket(s)));
        if put != Some(Ok(())) {
            self.with_handles(|net, tree, grants| {
                net.release(k);
                undo_ends(net, tree, grants, &[(g, s)]);
            });
            return Err(ENOMEM);
        }
        let x = self.approvals_mut();
        x.approvers.push((by, k));
        // The adds that waited for it to ask, in the order they came.
        let mut waited: Vec<(u64, u32)> = x
            .pending
            .iter()
            .filter(|p| p.approver == by)
            .map(|p| (p.asked, p.id))
            .collect();
        waited.sort_unstable();
        for (_, id) in waited {
            let p = self.take_pending(|p| p.id == id).expect("waiting");
            match self.show(k, &p) {
                Ok(()) => self.approvals_mut().pending.push(p),
                Err(e) => {
                    audit(caused, Kind::Refused, &p, "its approver's channel is full");
                    reply(&p, Err(e));
                }
            }
        }
        Ok(())
    }

    /// Shows waiting add `p` on the approver's channel through the
    /// kernel's end `socket`, the requester by its number in the
    /// approver's domain: `EAGAIN` if the channel is full.
    fn show(&self, socket: u32, p: &Pending) -> Result<(), u16> {
        let pid = self.tree.get().get(p.cell).ok_or(ENOENT)?.pid();
        let shown = Approval {
            cell: pid,
            ..p.approval.clone()
        };
        with_net(|net| net.send_message(socket, &shown.encode(p.id), &[])).map_err(|_| EAGAIN)
    }

    /// Cell `by` answers approval request `id` it received: `ENOENT` if
    /// it has no such request waiting.
    #[inline(never)]
    pub(super) fn answer_for(&mut self, by: u32, id: u32, approve: bool) -> Result<(), u16> {
        let p = self
            .take_pending(|p| p.id == id && p.approver == by)
            .ok_or(ENOENT)?;
        self.decide(&p, approve);
        Ok(())
    }

    /// The adds waiting for the operator: each approval request's number
    /// and what it shows (the requester by kernel identifier).
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn host_approvals(&self) -> Vec<(u32, Approval)> {
        self.approvals_from(0)
            .expect("room for the approvals")
            .into_iter()
            .map(|(id, a)| (id, a.clone()))
            .collect()
    }

    /// Those numbered from `from` on, in the order of their numbers.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn approvals_from(&self, from: u32) -> Result<Vec<(u32, &Approval)>, rhizo_control::Error> {
        let mut rows = Vec::new();
        let pending = self.approvals.iter().flat_map(|x| &x.pending);
        for p in pending.filter(|p| p.approver == HOST && p.id >= from) {
            rows.try_reserve(1)
                .map_err(|_| rhizo_control::Error::NoMemory)?;
            rows.push((p.id, &p.approval));
        }
        rows.sort_unstable_by_key(|r| r.0);
        Ok(rows)
    }

    /// The operator answers approval request `id`: approves what it was
    /// `shown`, the requester by kernel identifier, or denies it (`None`).
    /// Whether it did: `false` if it was shown another than the one that
    /// waits, which goes on waiting; `None` if no such request waits for
    /// the operator.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn answer_approval(&mut self, id: u32, shown: Option<&Approval>) -> Option<bool> {
        let p = self.take_pending(|p| p.id == id && p.approver == HOST)?;
        if shown.is_some_and(|a| *a != p.approval) {
            self.approvals_mut().pending.push(p);
            return Some(false);
        }
        self.decide(&p, shown.is_some());
        Some(true)
    }

    /// How long adds wait for their approver, those waiting included.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn set_approval_wait(&mut self, ns: u64) {
        let x = self.approvals_mut();
        x.wait_ns = ns;
    }

    /// The approvals state, made at its first use.
    fn approvals_mut(&mut self) -> &mut Approvals {
        self.approvals.get_or_insert_with(|| {
            Box::new(Approvals {
                approvers: Vec::new(),
                pending: Vec::new(),
                lockfiles: Vec::new(),
                next: 1,
                wait_ns: WAIT_NS,
            })
        })
    }

    /// The first waiting add matching `f`, taken out.
    fn take_pending(&mut self, f: impl Fn(&Pending) -> bool) -> Option<Pending> {
        let x = self.approvals.as_mut()?;
        let at = x.pending.iter().position(f)?;
        Some(x.pending.swap_remove(at))
    }

    /// Answers waiting add `p`: approved, it is made if it still may be,
    /// of the module its approver was shown; denied, refused with `EACCES`.
    fn decide(&mut self, p: &Pending, approve: bool) {
        let made = match approve {
            true => self.add_for(p.cell, &p.add, Some(p)).map_err(|e| match e {
                Refused::No(e) => e,
                Refused::Ask(..) => unreachable!("approved"),
            }),
            false => Err(EACCES),
        };
        // Only the operator's own answer is the host's: a cell and its
        // parent can make adds wait, answer them and call them off without
        // end.
        let by = match p.approver {
            HOST => crate::audit::record,
            _ => caused,
        };
        match (approve, made) {
            (true, Ok(_)) => audit(by, Kind::Approved, p, "approved, made"),
            (true, Err(ESTALE)) => audit(
                by,
                Kind::Approved,
                p,
                "approved, refused: what it grants changed meanwhile",
            ),
            (true, Err(e)) => audit(
                by,
                Kind::Approved,
                p,
                &alloc::format!("approved, refused (errno {e})"),
            ),
            (false, _) => audit(by, Kind::Refused, p, "denied"),
        }
        reply(p, made);
    }

    /// When the next waiting add is due, if any.
    pub(super) fn approvals_due(&self) -> Option<u64> {
        let x = self.approvals.as_ref()?;
        let first = x.pending.iter().map(|p| p.asked).min()?;
        Some(first.saturating_add(x.wait_ns))
    }

    /// Refuses the waiting adds due by `now` (`ETIMEDOUT`).
    #[cold]
    #[inline(never)]
    pub(super) fn expire_approvals(&mut self, now: u64) {
        let wait = self.approvals.as_ref().map_or(u64::MAX, |x| x.wait_ns);
        while let Some(p) = self.take_pending(|p| p.asked.saturating_add(wait) <= now) {
            audit(caused, Kind::Refused, &p, "past its deadline");
            reply(&p, Err(ETIMEDOUT));
        }
    }

    /// Cell `by` asks the operator for a module with `lockfile` (design
    /// D5): kept until the host takes it, its bytes counted against the
    /// cell's memory meanwhile. Returns its number. Refused: `EINVAL` if
    /// empty, `EMSGSIZE` past [`LOCKFILE_MAX`] bytes, `EBUSY` while the
    /// cell has one kept, `ENOMEM` past its memory.
    #[inline(never)]
    pub(super) fn request_lockfile(&mut self, by: u32, lockfile: &[u8]) -> Result<u32, u16> {
        match lockfile.len() {
            0 => return Err(EINVAL),
            n if n > LOCKFILE_MAX => return Err(EMSGSIZE),
            _ => {}
        }
        if self
            .approvals
            .as_ref()
            .is_some_and(|x| x.lockfiles.iter().any(|m| m.cell == by))
        {
            return Err(EBUSY);
        }
        if self.with_live(by, |l| l.frames.charge(lockfile.len() as u64)) != Some(true) {
            return Err(ENOMEM);
        }
        let x = self.approvals_mut();
        let id = x.next;
        x.next = x.next.wrapping_add(1).max(1);
        x.lockfiles.push(ModuleRequest {
            id,
            cell: by,
            lockfile: lockfile.to_vec(),
        });
        let detail = alloc::format!(
            "module request {id}: a lockfile of {} bytes",
            lockfile.len()
        );
        caused(Kind::ModuleRequested, by, 0, detail.as_bytes());
        Ok(id)
    }

    /// The oldest lockfiles cells asked for modules with, as many as one
    /// reply holds ([`lockfiles_taken`]), taken: the kernel forgets
    /// them, gives their bytes back to their askers' memory, and each asker
    /// may ask again. The others wait for the next call.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn take_lockfiles(&mut self) -> Vec<ModuleRequest> {
        let taken: Vec<ModuleRequest> = self.approvals.as_mut().map_or(Vec::new(), |x| {
            let n = lockfiles_taken(x.lockfiles.iter().map(|m| m.lockfile.len()));
            x.lockfiles.drain(..n).collect()
        });
        for m in &taken {
            self.with_live(m.cell, |l| l.frames.credit(m.lockfile.len() as u64));
        }
        taken
    }

    /// Cell `id` moved in the tree: its add waiting for the parent it had
    /// is refused (`ECANCELED`, design D6 of `bound-promotion`), and may be
    /// asked again.
    pub(super) fn adds_moved(&mut self, id: u32) {
        if self.approvals.is_none() {
            return;
        }
        let parent = self.tree.get().get(id).map_or(HOST, |n| n.parent());
        while let Some(p) =
            self.take_pending(|p| p.cell == id && p.approver != HOST && p.approver != parent)
        {
            audit(
                caused,
                Kind::Refused,
                &p,
                "cancelled: its requester left its parent",
            );
            reply(&p, Err(ECANCELED));
        }
    }

    /// Cell `id` ended or was suspended: its waiting add is refused
    /// (`ECANCELED`), and so are those it was to approve, whose channel
    /// goes; its lockfile is dropped.
    #[cold]
    pub(super) fn approvals_left(&mut self, id: u32) {
        let mine = self.approvals.as_mut().and_then(|x| {
            let at = x.lockfiles.iter().position(|m| m.cell == id)?;
            Some(x.lockfiles.remove(at))
        });
        if let Some(m) = mine {
            self.credit(id, m.lockfile.len() as u64);
        }
        while let Some(p) = self.take_pending(|p| p.cell == id || p.approver == id) {
            audit(
                caused,
                Kind::Refused,
                &p,
                "cancelled: its requester or approver left",
            );
            reply(&p, Err(ECANCELED));
        }
        let Some(x) = self.approvals.as_mut() else {
            return;
        };
        if let Some(at) = x.approvers.iter().position(|a| a.0 == id) {
            let (_, k) = x.approvers.swap_remove(at);
            with_net(|net| net.release(k));
        }
    }
}

/// Audits what became of waiting add `p` (design D2: every answer, and
/// who gave it).
fn audit(record: Recorder, kind: Kind, p: &Pending, what: &str) {
    let a = &p.approval;
    let by = match p.approver {
        HOST => "the operator",
        _ => "its parent",
    };
    // Its first 16 bytes, as `module-loaded` names it.
    let mut digest = String::new();
    for b in &a.grants.digest[..16] {
        let _ = write!(digest, "{b:02x}");
    }
    let detail = alloc::format!(
        "approval {} by {by} of {} {} as `{}`, digest {digest}, egress {:?}: {what}",
        p.id,
        String::from_utf8_lossy(&a.module),
        String::from_utf8_lossy(&a.version),
        String::from_utf8_lossy(&a.label),
        a.egress,
    );
    record(kind, p.cell, 0, detail.as_bytes());
}

/// Audits add `a` of cell `by`, refused with `EACCES`: past its policy's
/// whitelist or its egress (spec `cell-modules`, a module child's adds
/// under its empty policy among them). A denial, folded as others are.
#[cold]
fn refused(by: u32, a: &Add) {
    let detail = alloc::format!(
        "add of {} (version `{}`) as `{}` refused: not within its module policy, egress or delegation",
        String::from_utf8_lossy(&a.module),
        String::from_utf8_lossy(&a.version),
        String::from_utf8_lossy(&a.label),
    );
    caused(Kind::Tree, by, 0, detail.as_bytes());
}

/// The policy delegation `d` gives, or `EINVAL` for labels that are no
/// labels or more entries than a policy holds.
fn delegation(d: &Modules) -> Result<Policy, u16> {
    let mut entries = Vec::new();
    for e in &d.entries {
        entries.push(Entry {
            module: label(&e.module)?,
            version: label(&e.version)?,
            caps: Caps {
                memory: e.memory,
                cpu_ns: e.cpu_ns,
                sockets: e.sockets,
            },
            ask: e.flags & allow::ASK != 0,
            egress_granted: e.flags & allow::EGRESS_GRANTED != 0,
            unsigned: e.flags & allow::UNSIGNED != 0,
        });
    }
    let budget = Budget {
        children: d.children,
        memory: d.memory,
        cpu_ns: d.cpu_ns,
        sockets: d.sockets,
    };
    let approver = match d.host {
        true => Approver::Host,
        false => Approver::Parent,
    };
    Policy::new(budget, approver, &entries).map_err(cap_errno)
}

/// `limits` with a delegated `slice` on top: its children as
/// descendants.
fn with_slice(limits: Limits, slice: Budget) -> Limits {
    Limits {
        memory: limits.memory.saturating_add(slice.memory),
        cpu_ns: limits.cpu_ns.saturating_add(slice.cpu_ns),
        sockets: limits.sockets.saturating_add(slice.sockets),
        cells: limits.cells.saturating_add(slice.children),
    }
}

/// Audits add `a` of cell `by`, made with delegation `d` (design D3a): its
/// budget and entries.
#[cold]
fn delegated_to(by: u32, a: &Add, d: &Modules) {
    let mut detail = alloc::format!(
        "add of {} (version `{}`) as `{}` delegated: {} children, {} MiB, {} sockets, approver host; entries:",
        String::from_utf8_lossy(&a.module),
        String::from_utf8_lossy(&a.version),
        String::from_utf8_lossy(&a.label),
        d.children,
        d.memory >> 20,
        d.sockets,
    );
    for (i, e) in d.entries.iter().enumerate() {
        detail.push_str(if i == 0 { " " } else { ", " });
        detail.push_str(&String::from_utf8_lossy(&e.module));
        if !e.version.is_empty() {
            detail.push(' ');
            detail.push_str(&String::from_utf8_lossy(&e.version));
        }
    }
    caused(Kind::Delegated, by, 0, detail.as_bytes());
}

/// Sends waiting add `p` its answer.
fn reply(p: &Pending, made: Result<u32, u16>) {
    let frame = match made {
        Ok(pid) => CellReply::Done(pid),
        Err(e) => CellReply::Failed(e),
    }
    .encode(p.request);
    with_net(|net| {
        let _ = net.answer(p.cell, &frame, &[]);
    });
}

/// A loaded module's template as the base of a delta file (design D4):
/// published, its frames are public.
struct BaseTemplate(PageTable<Format>);

impl rhizo_snapshot::Base for BaseTemplate {
    fn share(&mut self, virt: u64, size: PageSize) -> Option<u64> {
        // Its tables may be shared with its copies.
        sharing(true, || {
            let t = self.0.translate(&DirectMap, virt)?;
            (t.size == size && KernelFrames.try_share(t.phys, size)).then_some(t.phys)
        })
    }

    fn read(&mut self, virt: u64, to: &mut [u8]) -> bool {
        sharing(true, || {
            rhizo_cell::memory::copy_from(&self.0, &DirectMap, virt, to).is_ok()
        })
    }
}
