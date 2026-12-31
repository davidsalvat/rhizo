//! The control kernel's tree requests (protocol version 4, design D14 of
//! `add-cell-hierarchy`): placing the cells the host makes, moving them,
//! setting their policies and limits, subtree operations, and requests
//! scoped to a subtree (`rhizo scope`). The host names cells by its own
//! identifiers; the tree knows the kernel's.

use super::{Body, Entry, Error, Outcome, Place, Server, no_memory};
use crate::audit::{self, Kind};
use crate::cell::{wire_egress, wire_limits};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_cap::{self as cap, Actor, HOST, Label};
use rhizo_control::part::{Names, PART_BYTES, Part, cell_row_max};
use rhizo_control::{self as wire, CellInfo, Placement, Request, TreeInfo};

/// New module children entered in the table with one pass over it.
const ADOPTED: usize = 2048;

// The largest row of a list fits a part.
const _: () = {
    use cap::limits::{LABEL_MAX, MODULE_ENTRIES_MAX, RULES_MAX};
    assert!(cell_row_max(LABEL_MAX, RULES_MAX, MODULE_ENTRIES_MAX) <= PART_BYTES);
};

/// Why a domain takes no more cells (change `bound-domain-numbers`).
pub(super) const NO_NUMBER: &str = "the domain has given its last cell number: make new cells as \
     roots";

/// A tree refusal, for people.
pub(super) fn tree_error(e: cap::Error) -> (Error, String) {
    if e == cap::Error::TooComplex {
        return too_complex();
    }
    let (error, why) = match e {
        cap::Error::NotFound => (Error::NoCell, "no such cell in the tree"),
        cap::Error::Denied => (
            Error::Denied,
            "it widens what the parent allows, or the requester has no authority over the cell",
        ),
        cap::Error::Budget => (
            Error::Invalid,
            "the parent's free budget cannot hold these limits: give the cell memory, sockets \
             and descendants (--mem, --sockets, --cells) within it",
        ),
        cap::Error::Unlimited => (
            Error::Invalid,
            "the parent's memory, sockets or descendants are unlimited: limit them before it \
             has children",
        ),
        cap::Error::TooDeep => (Error::Invalid, "deeper than 16 cells below the host"),
        cap::Error::TooManyChildren => (Error::Invalid, "more than 1024 children"),
        cap::Error::Cycle => (
            Error::Invalid,
            "the new parent is in the cell's own subtree",
        ),
        cap::Error::Invalid => (
            Error::Invalid,
            "a value out of bounds (CPU weight 1 to 10000; an exclusive CPU set for a root \
             only, of CPUs the VM has, never CPU 0, and none another root's set holds)",
        ),
        cap::Error::Exists => (Error::Failed, "the cell is in the tree already"),
        cap::Error::NoMemory => (Error::NoMemory, "the tree's records do not fit"),
        cap::Error::NoNumber => (Error::NoMemory, NO_NUMBER),
        cap::Error::Closing => (
            Error::Failed,
            "closing: its subtree is being killed, suspended or ended; try again once it is done",
        ),
        cap::Error::Process => (
            Error::Failed,
            "it is a process: ask it of the cell that leads its crew",
        ),
        // Refusals of handles and channels, which tree requests never make.
        cap::Error::TooManyHandles
        | cap::Error::Full
        | cap::Error::Pipe
        | cap::Error::TooBig
        | cap::Error::TooManyRefs => (Error::Failed, "not a tree refusal"),
        cap::Error::TooComplex => unreachable!("answered above"),
    };
    (error, String::from(why))
}

/// The refusal of no limits for a cell that gave part of them away.
const CARVED: &str = "it has children or a module budget, carved from its limits: give it \
                      memory, sockets and descendants (--mem, --sockets, --cells), or end its \
                      children first";

/// How the refusal of an exposure check past its bound begins.
pub(super) const TOO_COMPLEX: &str = "exposure check too complex";

/// An exposure check past its bound of work (design D10 of
/// `park-idle-cells`): `Failed`, which the request's audit records as a
/// tree denial.
pub(super) fn too_complex() -> (Error, String) {
    let why = format!("{TOO_COMPLEX}: past {} units", cap::CHECK_WORK_MAX);
    (Error::Failed, why)
}

fn invalid(why: String) -> (Error, String) {
    (Error::Invalid, why)
}

/// The tree's limits from the wire's.
fn limits_of(l: &wire::Limits) -> cap::Limits {
    cap::Limits {
        memory: l.memory,
        cpu_ns: l.cpu_ns,
        sockets: l.sockets,
        cells: l.cells,
    }
}

/// The tree's egress policy from the wire's: each rule checked, with the
/// reason when one is refused (spec `control-plane`, malformed tree
/// request).
pub(super) fn egress_of(e: &wire::Egress) -> Result<cap::Egress, (Error, String)> {
    Ok(match e {
        wire::Egress::None => cap::Egress::None,
        wire::Egress::Full => cap::Egress::Full,
        wire::Egress::Rules(rules) => {
            if rules.len() > cap::limits::RULES_MAX {
                return Err(invalid(format!(
                    "{} egress rules; at most {}",
                    rules.len(),
                    cap::limits::RULES_MAX
                )));
            }
            let mut out = Vec::new();
            out.try_reserve_exact(rules.len())
                .map_err(|_| (Error::NoMemory, String::new()))?;
            for (k, r) in rules.iter().enumerate() {
                let proto = match r.proto {
                    wire::Proto::Tcp => cap::Proto::Tcp,
                    wire::Proto::Udp => cap::Proto::Udp,
                    wire::Proto::Any => cap::Proto::Any,
                };
                let rule =
                    cap::Rule::new(proto, r.addr, r.prefix, r.lo, r.hi).ok_or_else(|| {
                        invalid(if r.prefix > 32 {
                            format!("egress rule {}: prefix {} over 32", k + 1, r.prefix)
                        } else {
                            format!("egress rule {}: ports {} to {} are none", k + 1, r.lo, r.hi)
                        })
                    })?;
                out.push(match r.opens {
                    false => rule,
                    true => rule.opening().ok_or_else(|| {
                        let k = k + 1;
                        invalid(format!(
                            "egress rule {k}: only TCP to one address and port opens the floor"
                        ))
                    })?,
                });
            }
            cap::Egress::rules(&out).map_err(tree_error)?
        }
    })
}

/// The deny floor's rules from the wire's (`floor`, design D7): at most
/// [`FLOOR_MAX`](cap::limits::FLOOR_MAX), each checked as an egress rule,
/// kept as given.
pub(super) fn floor_rules(rules: &[wire::Rule]) -> Result<Vec<cap::Rule>, (Error, String)> {
    let max = cap::limits::FLOOR_MAX;
    if rules.len() > max {
        return Err(invalid(format!(
            "{} floor rules; at most {max}",
            rules.len()
        )));
    }
    rules
        .iter()
        .enumerate()
        .map(|(k, r)| {
            let proto = match r.proto {
                wire::Proto::Tcp => cap::Proto::Tcp,
                wire::Proto::Udp => cap::Proto::Udp,
                wire::Proto::Any => cap::Proto::Any,
            };
            cap::Rule::new(proto, r.addr, r.prefix, r.lo, r.hi)
                .ok_or_else(|| invalid(format!("floor rule {}: {r:?}", k + 1)))
        })
        .collect()
}

/// What a placement asks of the tree, checked.
pub(super) fn spec_of(p: &Placement) -> Result<cap::Spec, (Error, String)> {
    let label = Label::new(&p.label).map_err(|_| {
        invalid(format!(
            "label `{}`: at most {} bytes of [A-Za-z0-9._-]",
            String::from_utf8_lossy(&p.label),
            cap::limits::LABEL_MAX
        ))
    })?;
    let weight = match p.cpu_weight {
        0 => cap::limits::WEIGHT_DEFAULT,
        w if (cap::limits::WEIGHT_MIN..=cap::limits::WEIGHT_MAX).contains(&w) => w,
        w => {
            return Err(invalid(format!(
                "CPU weight {w}: from {} to {}",
                cap::limits::WEIGHT_MIN,
                cap::limits::WEIGHT_MAX
            )));
        }
    };
    Ok(cap::Spec {
        limits: limits_of(&p.limits),
        on_parent_end: match p.on_parent_end {
            wire::OnParentEnd::Cascade => cap::OnParentEnd::Cascade,
            wire::OnParentEnd::Promote => cap::OnParentEnd::Promote,
        },
        procs: false,
        egress: egress_of(&p.egress)?,
        ceiling: p.ceiling.as_ref().map(egress_of).transpose()?,
        label,
        weight,
        cpu_max: p.cpu_max,
        cpus: p.cpus,
        // Protocol version 4 gives no module policy.
        modules: cap::modules::Policy::EMPTY,
        modules_spent: 0,
    })
}

impl Server {
    /// The kernel cell of host cell `id` in the tree.
    pub(super) fn node_of(&self, id: u32) -> Result<u32, (Error, String)> {
        let e = self.at(id).ok_or((Error::NoCell, String::new()))?;
        if matches!(e.place, Place::Ended(_)) {
            return Err((Error::NotRunning, String::from("the cell ended")));
        }
        if self.host.tree().get(e.cell).is_none() {
            return Err(invalid(format!(
                "cell {id} is not in the tree: a loaded cell joins it when it is resumed"
            )));
        }
        Ok(e.cell)
    }

    /// The host's identifier of kernel cell `cell` (0 if it has none).
    pub(super) fn host_id(&self, cell: u32) -> u32 {
        self.cells
            .iter()
            .find(|e| e.cell == cell && !matches!(e.place, Place::Ended(_)))
            .map_or(0, |e| e.id)
    }

    /// Enters the module children the kernel made at their agents'
    /// requests (design D1 of `add-cell-modules`) in the table, each under
    /// the next identifier and named by its module, so that the host sees
    /// and names them (`ps`, `module list`, approvals). `false`: over
    /// `most` were new, and some are left for another call. Refused when
    /// memory cannot hold one more: they are left too.
    pub(super) fn adopt_modules(&mut self, most: usize) -> Result<bool, Error> {
        let (mut entered, mut batch) = (0, ADOPTED);
        loop {
            match self.adopt_batch(batch, entered < most) {
                Ok(None) => return Ok(true),
                Ok(Some(0)) => return Ok(false),
                Ok(Some(n)) => entered += n,
                Err(e) if batch == 1 => return Err(e),
                Err(_) => batch /= 2,
            }
        }
    }

    /// Enters the next `most` new module children, all or none; `None`:
    /// there are none. With `enter` not set, only says whether there are.
    fn adopt_batch(&mut self, most: usize, enter: bool) -> Result<Option<usize>, Error> {
        // The tree is in the order of the kernel's numbers, which only rise,
        // and a cell enters it as a module child in the operation that drew
        // its number, never later: those up to `adopted` were looked at.
        let tree = self.host.tree();
        let mut new = tree.modules_after(self.adopted, None).peekable();
        if new.peek().is_none() {
            return Ok(None);
        }
        if !enter {
            return Ok(Some(0));
        }
        let mut batch = Vec::new();
        for n in new.take(most) {
            batch.try_reserve(1).map_err(|_| Error::NoMemory)?;
            batch.push((n, None));
        }
        let root = |cell| tree.root_of(cell).unwrap_or(0);
        let mut names = Names::new(batch.iter().flat_map(|&(c, _)| [c, root(c)]))?;
        self.name(&mut names);
        self.cells
            .try_reserve(batch.len())
            .map_err(|_| Error::NoMemory)?;
        // Their images' names, each a block of a label's size.
        let mut room: Vec<u8> = Vec::new();
        room.try_reserve_exact(2 * cap::limits::LABEL_MAX * batch.len())
            .map_err(|_| Error::NoMemory)?;
        drop(room);
        self.host.modules_of(&mut batch);
        let entered = batch.len();
        for (cell, module) in batch {
            self.adopted = cell;
            if names.host(cell) != 0 {
                continue;
            }
            let image = self.host.module_name(module).to_vec();
            let above = self.host.tree().root_of(cell).unwrap_or(0);
            let root = self.at(names.host(above)).map(|e| e.root);
            self.add(image, cell, root);
        }
        Ok(Some(entered))
    }

    /// Module children not in the table, as memory had no room for them; of
    /// the subtree of kernel cell `top` only, if given.
    pub(super) fn left_out(&self, top: Option<u32>) -> u32 {
        self.host.tree().modules_after(self.adopted, top).count() as u32
    }

    /// Finds the host's numbers of `names`, in one pass over the table.
    pub(super) fn name(&self, names: &mut Names) {
        for e in &self.cells {
            if !matches!(e.place, Place::Ended(_)) {
                names.found(e.cell, e.id);
            }
        }
    }

    /// `list`: every cell, or the part numbered from `from` on; of the
    /// subtree of kernel cell `top` only, if given.
    pub(super) fn list(&self, from: Option<u32>, top: Option<u32>) -> Outcome {
        let mut part = Part::new(from);
        let first = self.cells.partition_point(|e| e.id < from.unwrap_or(0));
        for e in &self.cells[first..] {
            let shown = top.is_none_or(|top| self.holds(top, e));
            let heap = shown.then(|| self.row_heap(e));
            if !part.offer(e.id, heap, || self.row(e)).map_err(no_memory)? {
                break;
            }
        }
        let trees = part.rows.iter().filter_map(|r| r.tree.as_ref());
        let named = trees.flat_map(|t| [t.parent, t.root]);
        let mut names = Names::new(named).map_err(no_memory)?;
        self.name(&mut names);
        for t in part.rows.iter_mut().filter_map(|r| r.tree.as_mut()) {
            (t.parent, t.root) = (names.host(t.parent), names.host(t.root));
        }
        Ok(part.body(self.next, self.left_out(top)))
    }

    /// Where a placement puts a cell: its parent in the tree and its spec,
    /// checked before the cell is made.
    pub(super) fn target(&self, p: &Placement) -> Result<(u32, cap::Spec), (Error, String)> {
        let parent = match p.parent {
            0 => HOST,
            id => self.node_of(id)?,
        };
        let spec = spec_of(p)?;
        // Dropped in silence, it would be a cell that cannot connect.
        let above = self.host.tree().get(parent).map(|n| n.egress());
        if above.is_some_and(|e| spec.egress.opens_beyond(e)) {
            return Err((
                Error::Denied,
                String::from("its egress opens an endpoint its parent's does not"),
            ));
        }
        Ok((parent, spec))
    }

    /// The domain the row of kernel cell `cell` counts for, from that of
    /// its root; `None` for a root.
    pub(super) fn domain_of(&self, cell: u32) -> Option<u32> {
        // Every cell of a tree counts for one domain, its root's.
        let root = self.host.tree().root_of(cell).filter(|&r| r != cell)?;
        self.at(self.host_id(root)).map(|e| e.root)
    }

    /// Whether a snapshot of `size` bytes may be loaded to wait for host
    /// cell `parent` (design D1 to D4 of `bound-waiting-loads`), or why not.
    /// A client scoped to kernel cell `top` learns no figure of a cell
    /// above it.
    pub(super) fn may_wait(
        &mut self,
        parent: u32,
        size: u64,
        top: u32,
    ) -> Result<(), (Error, String)> {
        let to = self.node_of(parent)?;
        let cells = &self.cells;
        let waiting = cells.iter().filter_map(|e| {
            let Place::Suspended(s) = &e.place else {
                return None;
            };
            let parent = e.waits_for()?;
            let i = cells.binary_search_by_key(&parent, |e| e.id).ok()?;
            Some((cells[i].cell, s.held_bytes()))
        });
        let Err(why) = self.host.may_wait(to, size, waiting) else {
            return Ok(());
        };
        let cell = match why {
            cap::Waits::Refused(e) => return Err(tree_error(e)),
            cap::Waits::Cells { cell, .. } | cap::Waits::Memory { cell, .. } => cell,
        };
        if top != HOST && cell != top && !self.host.tree().is_ancestor(top, cell) {
            return Err(invalid(String::from(
                "a cell above has no room for more cells that wait to be resumed",
            )));
        }
        let id = self.host_id(cell);
        let mib = |b: u64| format!("{}.{} MiB", b >> 20, ((b & 0xf_ffff) * 10) >> 20);
        Err(invalid(match why {
            cap::Waits::Cells {
                own, room, waiting, ..
            } => match own {
                true => format!(
                    "cell {id} has room for {room} more cells, and {waiting} wait for it already"
                ),
                false => format!(
                    "cell {id} may have {room} cells below it, and {waiting} wait there already"
                ),
            },
            cap::Waits::Memory {
                own, room, waiting, ..
            } => {
                let (room, waiting, size) = (mib(room), mib(waiting), mib(size));
                match own {
                    true => format!(
                        "cell {id} has {room} free: {waiting} wait for it, and this file is {size}"
                    ),
                    false => format!(
                        "cell {id} may hold {room}: {waiting} wait below it, and this file is \
                         {size}"
                    ),
                }
            }
            cap::Waits::Refused(_) => String::new(),
        }))
    }

    /// What the row of `e` holds on the heap.
    fn row_heap(&self, e: &Entry) -> usize {
        let node = self.host.tree().get(e.cell);
        let placed = node.map_or(0, |n| {
            let rules = match n.egress() {
                cap::Egress::Rules(rules) => rules.len() * size_of::<wire::Rule>(),
                _ => 0,
            };
            let entry = size_of::<wire::cell::Allow>() + 2 * cap::limits::LABEL_MAX;
            let policy = size_of::<wire::cell::Modules>() + n.modules().entries().len() * entry;
            n.label().as_bytes().len() + rules + policy
        });
        e.image.len() + placed
    }

    /// The row of `e` in a list: its place in the tree, if it has one, with
    /// the kernel's identifiers of its parent and root.
    fn row(&self, e: &Entry) -> CellInfo {
        let node = match e.place {
            Place::Ended(_) => None,
            _ => self.host.tree().get(e.cell),
        };
        CellInfo {
            id: e.id,
            image: e.image.clone(),
            state: super::state_of(&e.place),
            tree: node.map(|n| TreeInfo {
                parent: n.parent(),
                root: self.host.tree().root_of(n.id()).unwrap_or(0),
                label: n.label().as_bytes().to_vec(),
                limits: wire_limits(n.limits()),
                egress: wire_egress(n.egress()),
                module: n.is_module(),
                modules: self.host.modules_shown(n.id()),
            }),
        }
    }

    /// Ends cell `target` and its subtree.
    pub(super) fn kill_tree(&mut self, target: u32) -> Outcome {
        let cell = self.node_of(target)?;
        self.host.kill_tree(cell, Actor::Host).map_err(tree_error)?;
        self.news.0 = true; // a template may be all that ended
        self.reap_as(audit::record);
        Ok(Body::None)
    }

    /// Suspends every running cell of `target`'s subtree.
    pub(super) fn suspend_tree(&mut self, target: u32) -> Outcome {
        let cell = self.node_of(target)?;
        let suspended = self
            .host
            .suspend_tree(cell, Actor::Host)
            .map_err(tree_error)?;
        self.reap();
        let mut ids = Vec::new();
        for (cell, snapshot) in suspended {
            match self
                .cells
                .iter_mut()
                .find(|e| e.cell == cell && matches!(e.place, Place::Live(_)))
            {
                Some(e) => {
                    e.place = Place::Suspended(snapshot);
                    ids.push(e.id);
                }
                // Every cell the host can name is in the table.
                None => {
                    crate::cell::close_parked(&snapshot);
                    self.host.drop_snapshot(&snapshot);
                }
            }
        }
        Ok(Body::Cells(ids))
    }

    /// Resumes every suspended cell of `target`'s subtree, parents first.
    pub(super) fn resume_tree(&mut self, target: u32) -> Outcome {
        let cell = self.node_of(target)?;
        let sub = self.host.tree().subtree(cell).map_err(tree_error)?;
        let suspended: Vec<u32> = sub
            .iter()
            .filter_map(|&c| {
                self.cells
                    .iter()
                    .find(|e| e.cell == c && matches!(e.place, Place::Suspended(_)))
                    .map(|e| e.id)
            })
            .collect();
        for &id in &suspended {
            self.resume(id)?;
        }
        Ok(Body::Cells(suspended))
    }

    pub(super) fn reparent(&mut self, target: u32, to: u32, cpus: u64) -> Outcome {
        let cell = self.node_of(target)?;
        let to = match to {
            0 => HOST,
            id => self.node_of(id)?,
        };
        // Taken before the move, which nothing after it can refuse.
        let mut moved = self.host.tree().subtree(cell).map_err(tree_error)?;
        moved.sort_unstable();
        self.host
            .reparent_on(cell, to, cpus, Actor::Host)
            .map_err(tree_error)?;
        // Their rows, and those of the cells that wait for them, count for
        // the domain they are in now.
        let root = self.domain_of(cell).unwrap_or(target);
        for i in 0..self.cells.len() {
            let e = &self.cells[i];
            let new = match e.waits_for() {
                // Its parent's row is before its own.
                Some(parent) => self.at(parent).map(|p| p.root),
                None => moved.binary_search(&e.cell).is_ok().then_some(root),
            };
            if let Some(root) = new {
                self.cells[i].root = root;
            }
        }
        Ok(Body::None)
    }

    pub(super) fn policy(
        &mut self,
        target: u32,
        egress: &wire::Egress,
        ceiling: Option<&wire::Egress>,
    ) -> Outcome {
        let cell = self.node_of(target)?;
        let egress = egress_of(egress)?;
        let ceiling = match ceiling {
            Some(c) => egress_of(c)?,
            None => egress.clone(),
        };
        self.host
            .set_policy(cell, egress, ceiling, Actor::Host)
            .map_err(tree_error)?;
        Ok(Body::None)
    }

    pub(super) fn limits(
        &mut self,
        target: u32,
        limits: &wire::Limits,
        budgets: wire::Budgets,
    ) -> Outcome {
        let cell = self.node_of(target)?;
        let old = self.host.tree().get(cell).map(|n| n.limits());
        let at = self.index(target)?;
        if let Place::Suspended(snapshot) = &self.cells[at].place {
            self.host.count_suspended(snapshot);
        }
        self.host
            .set_tree_limits(cell, limits_of(limits), Actor::Host)
            .map_err(|e| match e {
                cap::Error::Unlimited => (Error::Invalid, String::from(CARVED)),
                e => tree_error(e),
            })?;
        if budgets != wire::Budgets::NONE
            && let Err(e) = self.set_budgets(cell, budgets)
        {
            // All or nothing: the old limits, which held, come back.
            if let Some(old) = old {
                let _ = self.host.set_tree_limits(cell, old, Actor::Host);
            }
            return Err(e);
        }
        Ok(Body::None)
    }

    /// Whether host cell `id` is `root` (a kernel cell) or below it: a
    /// loaded cell that waits for its place in the tree is where the parent
    /// it will take is (design D4 of `scoped-transfers`).
    pub(super) fn inside(&self, root: u32, id: u32) -> bool {
        self.at(id).is_some_and(|e| self.holds(root, e))
    }

    /// Whether `e` is `root` (a kernel cell) or below it, as
    /// [`inside`](Self::inside).
    pub(super) fn holds(&self, root: u32, e: &Entry) -> bool {
        if let Some(parent) = e.waits_for() {
            // Loaded before the cell, so never the cell itself.
            return self.inside(root, parent);
        }
        let tree = self.host.tree();
        !matches!(e.place, Place::Ended(_))
            && tree.get(e.cell).is_some()
            && (e.cell == root || tree.is_ancestor(root, e.cell))
    }

    /// `request` from a client limited to host cell `root`'s subtree
    /// (spec `control-plane`, scoped host access): refused unless every
    /// cell it names is in the subtree, it moves nothing out of it, and it
    /// widens no policy or limit, and, without `save`, it takes no cell's
    /// bytes out (design D5 of `record-saves-in-the-kernel`). The kernel
    /// checks it, not only the
    /// host's server (design D14). The request is audited with its scope,
    /// let through or refused (design D18).
    pub(super) fn scoped(&mut self, id: u32, root: u32, save: bool, request: Request) -> Outcome {
        let top = self.node_of(root)?;
        let (name, target) = super::about(&request);
        // Where a transfer goes, never its token.
        let to = match &request {
            Request::Save { host, .. }
            | Request::SaveTree { host, .. }
            | Request::SaveViews { host, .. }
            | Request::Load { host, .. }
            | Request::LoadImage { host, .. } => {
                let [a, b, c, d] = host.ip;
                format!(", to {a}.{b}.{c}.{d}:{}", host.port)
            }
            _ => String::new(),
        };
        let mut checked = self.within(top, root, save, &request);
        if let (
            Ok(None),
            Request::Load {
                placement,
                size,
                template: false,
                ..
            },
        ) = (&checked, &request)
        {
            // Asked again as the load is executed, for the operator's words.
            let room = self.may_wait(placement.parent, *size, top);
            checked = room.map(|()| None);
        }
        // A scoped client never takes the operator's last places (design
        // D4 of `end-watches`), asked once the cell is known inside.
        if let (Ok(None), Request::Output(cell)) = (&checked, &request)
            && self
                .at(*cell)
                .is_some_and(|e| e.watchers.len() >= super::SCOPED_WATCHERS)
        {
            checked = Err((Error::Invalid, String::from("too many watchers")));
        }
        // Changes nothing: not audited, as a list is not (design D3 of
        // `show-cell-usage`).
        if let (Ok(None), Request::Usage { from, cell }) = (&checked, &request) {
            return self.usage(*from, *cell, Some(top));
        }
        match checked {
            Ok(None) => {
                // A load asked again at its end records only a refusal; a
                // read of files has a record of its own, which folds.
                let reads = matches!(request, Request::Files { .. } | Request::ReadFile { .. });
                if self.arrived.is_none() && !reads {
                    audit::record(
                        Kind::Scoped,
                        top,
                        0,
                        format!("{name} cell {target}, scoped to cell {root}{to}").as_bytes(),
                    );
                }
                self.scope = Some(root);
                let outcome = self.execute(id, request);
                self.scope = None;
                outcome
            }
            Ok(Some(body)) => Ok(body),
            Err((error, why)) => {
                let kind = match error {
                    Error::Denied => Some(Kind::Scope),
                    Error::Invalid => Some(Kind::Tree),
                    _ => None,
                };
                if let Some(kind) = kind {
                    audit::caused(
                        kind,
                        top,
                        0,
                        format!("{name} cell {target}, scoped to cell {root}: {why}").as_bytes(),
                    );
                }
                Err((error, why))
            }
        }
    }

    /// Whether `request` stays inside the subtree of `top`, host cell
    /// `root`: `None` if it does and is to be executed, the reply of a
    /// list (only the subtree's rows).
    fn within(
        &self,
        top: u32,
        root: u32,
        save: bool,
        request: &Request,
    ) -> Result<Option<Body>, (Error, String)> {
        let out = |what: &str| {
            Err((
                Error::Denied,
                format!("{what} is outside the subtree of cell {root}"),
            ))
        };
        let inside = |s: &Self, cell: u32| s.inside(top, cell);
        let placed = |s: &Self, p: &Placement| p.parent != 0 && inside(s, p.parent);
        let (from, request) = match request {
            Request::From { from, request } => (Some(*from), &**request),
            request => (None, request),
        };
        // A cell promoted when its parent ends would leave the subtree, and
        // a client may end that parent; a copy has its source's policy.
        let leaves = match request {
            Request::Run(run) => run.placement.on_parent_end == wire::OnParentEnd::Promote,
            Request::Load { placement, .. } => {
                placement.on_parent_end == wire::OnParentEnd::Promote
            }
            Request::Fork {
                cell, placement, ..
            } => {
                placement.on_parent_end == wire::OnParentEnd::Promote
                    || self
                        .cells
                        .iter()
                        .find(|e| e.id == *cell && matches!(e.place, Place::Live(_)))
                        .and_then(|e| self.host.tree().get(e.cell))
                        .is_some_and(|n| n.on_parent_end() == cap::OnParentEnd::Promote)
            }
            _ => false,
        };
        if leaves {
            return out("a cell promoted at its parent's end");
        }
        match request {
            Request::List => return self.list(from, Some(top)).map(Some),
            // Whichever cell it is for (design D9 of `add-volumes`).
            _ if request.names_volumes() => {
                return Err((
                    Error::Denied,
                    String::from("volumes are the host's to give"),
                ));
            }
            Request::Resume(cell)
                if self
                    .at(*cell)
                    .is_some_and(super::volumes::waits_for_volumes) =>
            {
                return Err((
                    Error::Denied,
                    String::from("volumes are the host's to give"),
                ));
            }
            // Else it would tell which images others run.
            Request::Run(run) if run.digest.is_some() => {
                return Err((
                    Error::Denied,
                    String::from("cells of an image are the host's to start"),
                ));
            }
            Request::Run(run) if !placed(self, &run.placement) => {
                return out("the new cell's parent");
            }
            Request::Run(run) if !run.accel.is_empty() => {
                return Err((
                    Error::Denied,
                    String::from("accelerator handles are the host's to give"),
                ));
            }
            Request::Load { bind_accel, .. } if !bind_accel.is_empty() => {
                return Err((
                    Error::Denied,
                    String::from("accelerator handles are the host's to give"),
                ));
            }
            Request::Run(run) if run.modules.is_some() => {
                return Err((
                    Error::Denied,
                    String::from("module policies are the host's to give"),
                ));
            }
            Request::Run(_) => {}
            Request::Load { placement, .. } if !placed(self, placement) => {
                return out("the loaded cell's parent");
            }
            Request::Load { bind, .. } => {
                if let Some(b) = bind.iter().find(|b| !inside(self, b.cell)) {
                    return out(&format!("cell {}", b.cell));
                }
            }
            Request::Usage { cell, .. } => {
                if *cell != 0 && !inside(self, *cell) {
                    return out(&format!("cell {cell}"));
                }
            }
            // The host's server ends its clients' watches, unscoped
            // (design D1 of `end-watches`).
            Request::Unwatch { .. } => {
                return Err((Error::Denied, String::from("unwatch is the host's")));
            }
            // So is a published port's traffic, whichever cell it is for
            // (design D3 of `publish-ports`).
            Request::Connect { .. } | Request::Bytes { .. } => {
                return Err((
                    Error::Denied,
                    String::from("published ports are the host's"),
                ));
            }
            Request::Grants(0) => return out("the whole grant table"),
            Request::Fork {
                cell, placement, ..
            } => {
                let template = matches!(
                    self.cells.iter().find(|e| e.id == *cell).map(|e| &e.place),
                    Some(Place::Template(_))
                );
                // A running cell's copies are its siblings: the root's
                // would be outside.
                let within = if template {
                    placed(self, placement)
                } else {
                    *cell != root
                };
                if !inside(self, *cell) || !within {
                    return out("the copies' place");
                }
            }
            Request::Grants(cell)
            | Request::Kill(cell)
            | Request::KillTree(cell)
            | Request::Signal { cell, .. }
            | Request::Suspend(cell)
            | Request::SuspendTree(cell)
            | Request::Resume(cell)
            | Request::ResumeTree(cell)
            | Request::Output(cell)
            | Request::CloseInput(cell)
            | Request::Freeze(cell)
            | Request::WriteFile { cell, .. }
            | Request::Input { cell, .. } => {
                if !inside(self, *cell) {
                    return out(&format!("cell {cell}"));
                }
            }
            // Every request whose reply or transfer is a cell's memory or
            // files: a new one belongs here.
            Request::Save { cell, .. }
            | Request::SaveTree { cell, .. }
            | Request::SaveViews { cell, .. }
            | Request::Files { cell, .. }
            | Request::ReadFile { cell, .. } => {
                if !inside(self, *cell) {
                    return out(&format!("cell {cell}"));
                }
                if !save {
                    return Err((
                        Error::Denied,
                        String::from(
                            "this scope may not save: its owner starts it with `rhizo scope --save`",
                        ),
                    ));
                }
            }
            Request::Reparent { cell, to, .. } => {
                if *cell == root || !inside(self, *cell) || *to == 0 || !inside(self, *to) {
                    return out("the move");
                }
            }
            Request::Policy {
                cell,
                egress,
                ceiling,
            } => {
                if !inside(self, *cell) {
                    return out(&format!("cell {cell}"));
                }
                let n = self.host.tree().get(self.node_of(*cell)?);
                let new = egress_of(egress)?;
                let new_ceiling = match ceiling {
                    Some(c) => egress_of(c)?,
                    None => new.clone(),
                };
                if !n.is_some_and(|n| {
                    new.within(n.egress())
                        && !new.opens_beyond(n.egress())
                        && new_ceiling.within(n.ceiling())
                }) {
                    return Err((Error::Denied, String::from("a scoped client only narrows")));
                }
            }
            Request::Limits {
                cell,
                limits,
                budgets,
            } => {
                if !inside(self, *cell) {
                    return out(&format!("cell {cell}"));
                }
                let node = self.node_of(*cell)?;
                let now = self.host.tree().get(node).map(|n| n.limits());
                let l = limits_of(limits);
                if !now.is_some_and(|n| {
                    l.memory <= n.memory
                        && l.cpu_ns <= n.cpu_ns
                        && l.sockets <= n.sockets
                        && l.cells <= n.cells
                }) || !self.narrows(node, *budgets)
                {
                    return Err((Error::Denied, String::from("a scoped client only narrows")));
                }
            }
            // Never one inside another: `from` was taken off above.
            Request::From { .. }
            | Request::Stats
            | Request::Shutdown
            | Request::Scoped { .. }
            | Request::Floor { .. }
            | Request::Publish { .. }
            | Request::Withdraw(_)
            | Request::Grant { .. }
            | Request::Revoke(_)
            | Request::Approvals
            | Request::Answer { .. }
            | Request::Accel { .. }
            | Request::Accels
            | Request::LoadImage { .. }
            | Request::LoadModule { .. }
            | Request::Modules
            | Request::UnloadModule { .. }
            | Request::ModuleRequests
            | Request::Volumes
            | Request::VolumeCreate { .. }
            | Request::VolumeGrow { .. }
            | Request::VolumeRemove(_) => {
                return Err((
                    Error::Denied,
                    String::from("not for a client scoped to a subtree"),
                ));
            }
        }
        Ok(None)
    }
}
