//! The ownership tree of the host's cells (spec `cell-hierarchy`, design D1
//! to D3 of `add-cell-hierarchy`): where each cell goes when it is made,
//! its domain and its number there, and what its end does to its subtree.

use super::shares::{Joins, To};
use super::*;
use alloc::string::String;
use rhizo_cap::{Actor, Egress, Error as TreeError, HOST, Limits, Spec, Tree};
use rhizo_control::audit::Kind;

/// A fresh domain identifier: from the cells' own counter, so never 0 and
/// never one another domain had in this boot.
fn fresh_domain() -> u32 {
    let next = |id: u32| id.checked_add(1);
    NEXT_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, next)
        .expect("more promotions than cells")
}

/// Sockets the reserved roots of every host hold (design D4 of
/// `add-cell-hierarchy`, roots and admission): the sum of their socket
/// limits, at most half of `rhizo_net::SOCKETS_MAX` (a connection costs
/// two sockets).
pub(super) static RESERVED_SOCKETS: AtomicU32 = AtomicU32::new(0);
/// Cells the reserved roots of every host hold: one each with its
/// descendant limit, at most `rhizo_cap::limits::CELLS_MAX`.
pub(super) static RESERVED_CELLS: AtomicU32 = AtomicU32::new(0);

/// Sockets and cells the reserved roots hold.
#[cfg(feature = "ktest")]
pub fn reserved() -> (u32, u32) {
    let now = |n: &AtomicU32| n.load(Ordering::Relaxed);
    (now(&RESERVED_SOCKETS), now(&RESERVED_CELLS))
}

/// Most sockets the reserved roots may hold together.
const RESERVED_SOCKETS_MAX: u64 = (rhizo_net::SOCKETS_MAX / 2) as u64;

/// The limits of a root with `quota`.
fn root_limits(quota: &Quota) -> Limits {
    Limits {
        memory: quota.memory,
        cpu_ns: quota.cpu_ns,
        sockets: quota.sockets,
        cells: u32::MAX,
    }
}

/// What the kernel's table of cells has for roots without a memory
/// limit: all of it less what reserved roots hold, used or not (design D4,
/// the table partitioned). The tree refuses such roots past it, and
/// copies of them, all or none ([`Tree::set_room`]); every other cell is a
/// reserved root or below one, within what it reserved.
pub(super) fn table_room() -> u32 {
    rhizo_cap::limits::CELLS_MAX.saturating_sub(RESERVED_CELLS.load(Ordering::Relaxed))
}

/// Records that a cell was refused, near cell `at`, because the domain has
/// no number left for it (change `bound-domain-numbers`): the caller hears
/// of it as of memory, which it is not. Out of line: no copy made comes
/// here.
#[cold]
#[inline(never)]
fn told(e: TreeError, at: u32) {
    if e == TreeError::NoNumber {
        let detail = b"refused: the domain has given its last cell number";
        crate::audit::caused(Kind::Tree, at, 0, detail);
    }
}

/// See [`Host::most_free_between_ends`].
#[cfg(feature = "ktest")]
static MOST_FREE: AtomicU64 = AtomicU64::new(0);

/// The CPU time counted for cell `id` ([`Host::each_count`]).
struct Count {
    id: u32,
    ns: u64,
    /// Whether this pass found its count.
    found: bool,
}

impl Host {
    /// Runs `f`, which takes the identifiers of what cell `by` asked for, and
    /// counts those it took, whether it then failed or not: what fails
    /// before it takes one can be asked for without end and uses up nothing.
    /// Not run, and the refusal recorded, once the cell's domain and those it
    /// shares its count with have their part of what is left
    /// ([`Tree::may_ask`]).
    pub(super) fn taking_id<R>(
        &mut self,
        by: u32,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Result<R, TreeError> {
        let given = NEXT_ID.load(Ordering::Relaxed);
        let left = ASKED_IDS.saturating_sub(given);
        let family = self.tree_room(|t| t.may_ask(by, left));
        if family == Err(TreeError::Budget) {
            let detail = b"refused: its domain asked for its part of the identifiers left";
            crate::audit::caused(Kind::Tree, by, 0, detail);
        }
        let got = family.map(|family| {
            let r = f(self);
            let took = NEXT_ID.load(Ordering::Relaxed) - given;
            self.tree_room(|t| t.took(family, took));
            r
        });
        if given >= ASKED_IDS / 4 * 3 && !ASKED_TOLD.load(Ordering::Relaxed) {
            self.tell_asked(given);
        }
        got
    }

    /// Records, once, that three quarters of the identifiers cells can ask
    /// for are used, `given` in all, and by whom most.
    #[cold]
    #[inline(never)]
    fn tell_asked(&self, given: u32) {
        let Some(asked) = self.tree.get().asked_most() else {
            return;
        };
        let rest = u64::from(given).saturating_sub(asked.all);
        let detail = alloc::format!(
            "three quarters of the identifiers for what cells ask are used: most by this root and the domains on its count, {}; {rest} by the host and ended domains",
            asked.most
        );
        // Not among what cells cause, which may have filled their part of the
        // ring: there is one of it. Told again if it was dropped.
        let told = crate::audit::recorded(Kind::Tree, asked.root, 0, detail.as_bytes());
        ASKED_TOLD.store(told, Ordering::Relaxed);
    }

    /// Whether the kernel can take reserved roots holding `more` than they
    /// do (design D4, roots and admission): memory that cells can take now,
    /// less what is set aside for other reserved domains (the kernel's
    /// caches dropped if need be), sockets within half of the kernel's and
    /// cells within its cell table, beside the roots without a memory limit
    /// in it. The memory is set aside at once, until
    /// [`put_aside`](Self::put_aside), which the caller calls whatever
    /// comes of it.
    fn admits(&mut self, more: Limits) -> bool {
        debug_assert_eq!(self.admitted, 0, "admitted, and never put aside");
        let sockets = u64::from(RESERVED_SOCKETS.load(Ordering::Relaxed)) + u64::from(more.sockets);
        let cells = u64::from(RESERVED_CELLS.load(Ordering::Relaxed))
            + u64::from(self.tree.get().unreserved())
            + u64::from(more.cells);
        sockets <= RESERVED_SOCKETS_MAX
            && cells <= u64::from(rhizo_cap::limits::CELLS_MAX)
            && (more.memory == 0 || {
                closing_gives_way(more.memory);
                let fits = admit(more.memory);
                if fits {
                    self.admitted += more.memory.div_ceil(FRAME_SIZE) as i64;
                }
                fits
            })
    }

    /// Adds `more`, what meters set aside from now on, to the
    /// [`RESERVE`](memory::RESERVE), in one step with giving back what an
    /// [admission](Self::admits) set aside for them. 0: nothing came of it.
    pub(super) fn put_aside(&mut self, more: i64) {
        memory::RESERVE.add(more - core::mem::take(&mut self.admitted));
    }

    /// The tree of this host's cells.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn tree(&self) -> &Tree {
        self.tree.get()
    }

    /// The domain of cell `id` (live, suspended or a template): what kernel
    /// state shared between cells is keyed by (`rhizo_cap::Node::domain`).
    pub fn domain(&self, id: u32) -> Option<u32> {
        self.tree.get().domain(id)
    }

    /// Makes `next` the next number of cell `id`'s domain.
    #[cfg(feature = "ktest")]
    pub fn set_next_number(&mut self, id: u32, next: u32) {
        let domain = self.domain(id).expect("a cell");
        self.tree_mut(|t| t.set_next_number(domain, next));
    }

    /// Enters `cell`, new and not yet run, as the root of a new domain, its
    /// number 1 (`getpid`, spec `linux-abi`); `false` if the tree has no
    /// room.
    pub(super) fn enter_root(&mut self, cell: &mut Cell) -> bool {
        // A new cell is no reserved root: the tree refuses it past the room
        // of the kernel's cell table reserved roots leave ([`table_room`]).
        let spec = Spec {
            limits: root_limits(&cell.quota),
            ..Spec::default()
        };
        let Ok(ready) = self.ready(1, true, |_| Joins::ROOT) else {
            return false;
        };
        let Ok(pid) = self.tree_mut(|t| t.add_root(cell.id, spec, 0)) else {
            return false;
        };
        cell.renumber(pid);
        cell.domain = cell.id;
        self.reshare(ready);
        true
    }

    /// Enters `child`, made at live cell `parent`'s request and not yet run,
    /// as its child with `spec` (design D14 of `add-cell-hierarchy`, a cell
    /// asking for a child): its limits carved from the parent's free
    /// budget, its policies within the parent's, and the exposure check
    /// passed (design D8). It takes its number and domain there, and its
    /// quota from its limits; a cell that never ran (`fresh`) numbers its
    /// thread the same. With `module`, it is a module child, carved from
    /// the parent's module budget (design D3 of `add-cell-modules`).
    /// Refused as the tree refuses it, changing nothing.
    pub(super) fn enter_child(
        &mut self,
        child: &mut Live,
        parent: u32,
        spec: Spec,
        fresh: bool,
        module: bool,
    ) -> Result<(), TreeError> {
        let id = child.cell.id;
        if module {
            self.count_module_rooms(parent);
        }
        let used = self.usage(parent);
        let by = Actor::Cell(parent);
        let capped = usize::from(spec.cpu_max != u32::MAX);
        let ready = self.ready(1, true, move |h| Joins {
            enter: 1,
            to: h.joining(parent, 1),
            capped,
            plain: true,
            own: h.left(parent, used),
        })?;
        self.tree_mut(|t| match module {
            true => t.add_module(id, parent, spec, by),
            false => t.add_child(id, parent, spec, by, &|_| used),
        })
        .inspect_err(|e| told(*e, parent))?;
        let tree = self.tree.get();
        let (Some(n), Some((own, budget))) = (tree.get(id), tree.own_with_modules(id)) else {
            unreachable!("just entered");
        };
        let (pid, domain) = (n.pid(), n.domain());
        if !self.handles_admit(tree, &[id]) {
            self.leave_child(child);
            return Err(TreeError::Denied);
        }
        let cell = &mut child.cell;
        match fresh {
            true => cell.renumber(pid),
            false => cell.pid = pid,
        }
        cell.domain = domain;
        let q = &mut cell.quota;
        (q.memory, q.cpu_ns, q.sockets) = (own.memory, own.cpu_ns, own.sockets);
        let q = cell.quota;
        let more =
            child.frames.move_limit(q.frames()) + child.frames.move_budget(budget / FRAME_SIZE, 0);
        child.fs.set_limits(q.files() as usize, q.sockets as usize);
        let more = more + self.sync_up(parent);
        memory::RESERVE.add(more);
        self.reshare(ready);
        Ok(())
    }

    /// Takes cell `id`, entered by [`enter_child`](Self::enter_child) and
    /// never run, out of the tree again, giving its parent its budget back.
    pub(super) fn leave_child(&mut self, child: &Live) {
        let id = child.cell.id;
        let parent = self.tree.get().get(id).map_or(HOST, |n| n.parent());
        let _ = self.tree_mut(|t| t.end(id, 0, &mut fresh_domain)); // a leaf
        self.take_back(child, parent);
        self.reshare_ended();
    }

    /// Gives `parent` back, in one step, what is set aside for `child`, which
    /// the tree does not have.
    pub(super) fn take_back(&mut self, child: &Live, parent: u32) {
        let more = child.frames.move_limit(u64::MAX) + child.frames.move_budget(0, 0);
        let more = more + self.sync_up(parent);
        memory::RESERVE.add(more);
    }

    /// Frames left of cell `id`'s module budget, which its meter sets
    /// aside beside its limit, and those of them for channels of its ended
    /// modules.
    pub(super) fn module_frames(&self, id: u32) -> (u64, u64) {
        let tree = self.tree.get();
        let budget = tree.own_with_modules(id).map_or(0, |o| o.1) / FRAME_SIZE;
        (budget, tree.module_rooms(id).div_ceil(FRAME_SIZE))
    }

    /// Whether cell `id` is a root of the tree.
    pub(super) fn is_root(&self, id: u32) -> bool {
        self.tree.get().get(id).is_some_and(|n| n.is_root())
    }

    /// Enters `copies`, made from cell `source` and not yet run, as its
    /// siblings (design D13): all, or none and `false`. They keep their
    /// threads' identifiers and take new numbers in their domain, never the
    /// source's (design D22).
    pub(super) fn enter_copies(&mut self, source: u32, copies: &mut [Box<Live>]) -> bool {
        // One copy, as most often, needs no list.
        let one = [copies.first().map_or(0, |c| c.cell.id)];
        let many: Vec<u32> = match copies.len() {
            1 => Vec::new(),
            _ => copies.iter().map(|c| c.cell.id).collect(),
        };
        let ids = if copies.len() == 1 {
            &one[..]
        } else {
            &many[..]
        };
        let mut placed = |k: usize, pid, domain| {
            if let Some(copy) = copies.get_mut(k) {
                (copy.cell.pid, copy.cell.domain) = (pid, domain);
            }
        };
        self.add_copies(source, ids, &mut placed)
    }

    /// Adds `ids` to the tree as copies of cell `source`, telling `placed`
    /// each one's number and domain: all, or none and `false`.
    #[inline(never)]
    fn add_copies(
        &mut self,
        source: u32,
        ids: &[u32],
        placed: &mut dyn FnMut(usize, u32, u32),
    ) -> bool {
        let parent = self.tree.get().get(source).map_or(0, |n| n.parent());
        let used = self.usage(parent);
        if !self.enters(ids.len(), true) {
            return self.add_copies_ready(source, ids, parent, used, placed);
        }
        self.tree_mut(|t| t.add_copies(source, ids, &|_| used, placed))
            .inspect_err(|e| told(*e, source))
            .is_ok()
    }

    /// After copies of cell `source`, which has a memory limit, entered
    /// the tree (design D4): copies of a root are reserved roots the
    /// kernel's reservations count, with what the source gave its children
    /// back in their own limits; copies of a child are carved from its
    /// parent, which may then use that much less. Out of line: copies of
    /// cells without a memory limit never come here. The copies wipe their
    /// ranges now, within their own limits: without memory for that all are
    /// gone again, and `false`.
    #[cold]
    #[inline(never)]
    pub(super) fn copies_entered(&mut self, source: u32, copies: &mut [Box<Live>]) -> bool {
        let parent = self.tree.get().get(source).map_or(HOST, |n| n.parent());
        let mut more = 0;
        for copy in copies.iter_mut() {
            if let Some((own, budget)) = self.tree.get().own_with_modules(copy.cell.id) {
                copy.cell.quota.memory = own.memory;
                more += copy.frames.move_limit(copy.cell.quota.frames());
                more += copy.frames.move_budget(budget / FRAME_SIZE, 0);
            }
        }
        more += self.sync(parent);
        self.put_aside(more);
        let whole = (copies.iter()).all(|c| c.demand.wx.is_empty() || snapshot::wipe_copy(c));
        if !whole {
            for copy in copies {
                self.leave_child(copy);
                Self::discard(copy);
            }
        }
        if parent == HOST {
            self.refresh_reserved();
        }
        whole
    }

    /// Sets aside the memory limit and module budget of copy `id`, just
    /// entered and without a meter yet, in the step in which its parent
    /// loses them; its meter takes them over. Returns the limit in bytes.
    #[cold]
    #[inline(never)]
    fn hold_copy(&mut self, id: u32) -> u64 {
        let tree = self.tree.get();
        let parent = tree.get(id).map_or(HOST, |n| n.parent());
        let (own, budget) = tree.own_with_modules(id).unwrap_or((Limits::ZERO, 0));
        let meter = Meter::new(0, u64::MAX);
        let more =
            meter.move_limit(own.memory / FRAME_SIZE) + meter.move_budget(budget / FRAME_SIZE, 0);
        self.held_aside.push((id, meter));
        let more = more + self.sync_up(parent);
        self.put_aside(more);
        self.refresh_reserved();
        own.memory
    }

    /// Whether the kernel can take `n` copies of cell `source`: each copy
    /// of a reserved root is a reserved root holding its limits, admitted
    /// against the kernel's memory, sockets and cell table (design D4).
    /// Copies of other cells take nothing more of the kernel's. Out of
    /// line: only cells with a memory limit come here.
    #[cold]
    #[inline(never)]
    pub(super) fn admits_copies(&mut self, source: u32, n: usize) -> bool {
        let Some(node) = self.tree.get().get(source).filter(|n| n.is_root()) else {
            return true;
        };
        let one = node.limits().reservation();
        if one == Limits::ZERO {
            return true;
        }
        let n = n as u64;
        self.admits(Limits {
            memory: one.memory.saturating_mul(n),
            cpu_ns: 0,
            sockets: u32::try_from(u64::from(one.sockets) * n).unwrap_or(u32::MAX),
            cells: u32::try_from(u64::from(one.cells) * n).unwrap_or(u32::MAX),
        })
    }

    /// Whether the kernel can take cell `id` as a root with `limits` (a
    /// new root, or one whose limits change), against what it holds now:
    /// a reserved root's memory against what cells can take less what is
    /// set aside for others, its sockets against half of the kernel's and
    /// its descendants against the cell table (design D4, roots and
    /// admission). A root without a memory limit reserves nothing.
    fn admits_root(&mut self, id: u32, limits: Limits) -> bool {
        let new = limits.reservation();
        if new == Limits::ZERO {
            return true;
        }
        let old = self
            .tree
            .get()
            .get(id)
            .filter(|n| n.is_root())
            .map_or(Limits::ZERO, |n| n.limits().reservation());
        // Its old limit is whole already, in use or set aside for it, its
        // modules and its children; without one, only what it uses is, and
        // its queues are not until they fill.
        let (used, queues) = match self.held_by(id) {
            Some(held) => held,
            None => (self.with_live(id, |live| (live.frames.used(), live.frames.queues())))
                .unwrap_or_default(),
        };
        let used = used - queues.div_ceil(FRAME_SIZE);
        let has = used.max(old.memory / FRAME_SIZE);
        let more = (new.memory / FRAME_SIZE).saturating_sub(has);
        // A root without a memory limit leaves the count of those as it
        // takes its reservation.
        let was = self.tree.get().get(id).is_some_and(|n| n.is_root()) && old == Limits::ZERO;
        self.admits(Limits {
            memory: more * FRAME_SIZE,
            cpu_ns: 0,
            sockets: new.sockets.saturating_sub(old.sockets),
            cells: new
                .cells
                .saturating_sub(old.cells)
                .saturating_sub(u32::from(was)),
        })
    }

    /// The kernel's reservations follow this host's reserved roots, after
    /// a change to them: sockets kept from cells without a memory limit,
    /// and room in the cell table.
    pub(super) fn refresh_reserved(&mut self) {
        let now = self.tree.get().reserved_roots();
        let was = core::mem::replace(&mut self.reserved, now);
        if (now.sockets, now.cells) == (was.sockets, was.cells) {
            return;
        }
        let shift = |counter: &AtomicU32, from: u32, to: u32| {
            counter.fetch_add(to.wrapping_sub(from), Ordering::Relaxed);
        };
        shift(&RESERVED_CELLS, was.cells, now.cells);
        shift(&RESERVED_SOCKETS, was.sockets, now.sockets);
        let sockets = RESERVED_SOCKETS.load(Ordering::Relaxed) as usize;
        with_net(|net| net.set_reserved(2 * sockets));
    }

    /// Records in `snapshot`, taken of cell `id`, its node's limits and
    /// policies (format version 11, spec `snapshots`, tree state).
    pub(super) fn record_tree(&self, snapshot: &mut Snapshot, id: u32) {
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
    pub(super) fn enter_restored(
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
            && let Some(n) = self.tree_mut(|t| {
                let n = t.rekey(origin, id).map(|n| (n.pid(), n.domain()));
                if n.is_some() {
                    signals::retarget(origin, id);
                }
                n
            })
        {
            (cell.pid, cell.domain) = n;
            if let Some(s) = self.suspended.last().filter(|s| s.resized) {
                cell.cpu_ns = s.cpu_ns; // less, if it was moved
                let q = &mut cell.quota;
                (q.memory, q.cpu_ns, q.sockets) = self.own_quota(id);
            }
            self.rekey_cap(origin, id);
            self.reshare(ready);
            return true;
        }
        // A snapshot of a cell this host still holds (a template's) makes a
        // copy of it: a sibling in its domain (design D13).
        if origin != 0 && self.tree.get().get(origin).is_some() {
            if limited && !self.admits_copies(origin, 1) {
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
        let plain = super::shares::plain_root(&spec);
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
        self.reshare(ready);
        if reserved {
            self.refresh_reserved();
        }
        true
    }

    /// The memory, CPU time and sockets cell `id` may use itself.
    #[cold]
    #[inline(never)]
    pub(super) fn own_quota(&self, id: u32) -> (u64, u64, u32) {
        let own = self.tree.get().own(id).unwrap_or(Limits::ZERO);
        (own.memory, own.cpu_ns, own.sockets)
    }

    /// The frames set aside for cell `id`, suspended or a copy being
    /// restored.
    pub(super) fn aside(&self, id: u32) -> u64 {
        let of = self.held_aside.iter().find(|h| h.0 == id);
        // A template's is not its copies'.
        let of = of.filter(|_| self.templates.iter().all(|(c, ..)| c.id != id));
        of.map_or(0, |(_, m)| m.limit().saturating_sub(m.used()))
    }

    /// The frames counted for suspended cell `id`, and the bytes of them
    /// for its queues.
    fn held_by(&self, id: u32) -> Option<(u64, u64)> {
        let s = self.suspended.iter().find(|s| s.id == id)?;
        Some((s.frames, s.queues))
    }

    /// Whether cell `id` waits suspended.
    #[inline]
    pub(super) fn is_suspended(&self, id: u32) -> bool {
        self.suspended.iter().any(|s| s.id == id)
    }

    /// The cell `suspended[at]` is gone. Returns the CPU time it had used
    /// and the frames still set aside for it.
    fn drop_waiting(&mut self, at: usize) -> (u64, u64) {
        let Suspended { id, cpu_ns, .. } = self.suspended.swap_remove(at);
        (cpu_ns, self.take_aside(id).map_or(0, |m| m.end()))
    }

    /// The meter that sets memory aside for cell `id`, suspended, a template
    /// or a copy being restored, which nothing does from now on.
    #[cold]
    #[inline(never)]
    pub(super) fn take_aside(&mut self, id: u32) -> Option<Meter> {
        let at = self.held_aside.iter().position(|h| h.0 == id)?;
        Some(self.held_aside.swap_remove(at).1)
    }

    /// Takes `cell`, just entered by [`enter_restored`] from a snapshot of
    /// cell `origin`, out of the tree again: suspended as it was, with what
    /// is set aside for it, or gone.
    ///
    /// [`enter_restored`]: Self::enter_restored
    pub(super) fn leave_restored(&mut self, cell: &Cell, origin: u32) {
        if cell.domain == cell.id || self.tree.get().get(origin).is_some() {
            // A new root or a copy: what was set aside for it is its
            // parent's again, or nobody's.
            let parent = self.tree.get().get(cell.id).map_or(HOST, |n| n.parent());
            let _ = self.tree_mut(|t| t.end(cell.id, 0, &mut fresh_domain));
            let held = self.take_aside(cell.id).map_or(0, |m| m.end());
            let more = self.sync_up(parent) - held as i64;
            self.put_aside(more);
            self.refresh_reserved();
        } else {
            self.tree_mut(|t| {
                if t.rekey(cell.id, origin).is_some() {
                    signals::retarget(cell.id, origin);
                }
            });
            self.rekey_cap(cell.id, origin);
        }
    }

    /// What cell `id` uses itself, as limits: its frames, CPU time and
    /// sockets while it is live or suspended, nothing otherwise.
    #[inline(always)] // the copy of a root's: no call for nothing
    fn usage(&mut self, id: u32) -> Limits {
        if id == rhizo_cap::HOST {
            return Limits::ZERO; // not a cell (and 0 is no cell's identifier)
        }
        self.with_live(id, |live| Limits {
            memory: live.frames.counted() * FRAME_SIZE,
            cpu_ns: live.cell.cpu_ns,
            sockets: live.fs.sockets_held(),
            cells: 0,
        })
        .unwrap_or_else(|| {
            let held = self.suspended.iter().find(|s| s.id == id);
            held.map_or(Limits::ZERO, |s| Limits {
                memory: s.frames * FRAME_SIZE,
                cpu_ns: s.cpu_ns,
                sockets: s.sockets,
                cells: 0,
            })
        })
    }

    /// [`add_copies`](Self::add_copies) when there is something to get
    /// [`ready`](Self::ready): out of the way of every other fork. `parent`,
    /// the source's, uses `used`.
    #[cold]
    #[inline(never)]
    fn add_copies_ready(
        &mut self,
        source: u32,
        ids: &[u32],
        parent: u32,
        used: Limits,
        placed: &mut dyn FnMut(usize, u32, u32),
    ) -> bool {
        let n = ids.len();
        let node = self.tree.get().get(source);
        let capped = node.is_some_and(|n| n.cpu_max() != u32::MAX);
        let joins = Joins {
            enter: n,
            to: self.joining(source, n),
            capped: usize::from(capped) * n,
            plain: true,
            own: self.left(parent, used),
        };
        let Ok(ready) = self.ready_for(joins) else {
            return false;
        };
        let entered = self
            .tree_mut(|t| t.add_copies(source, ids, &|_| used, placed))
            .inspect_err(|e| told(*e, source))
            .is_ok();
        if entered {
            self.reshare(ready);
        }
        entered
    }

    /// `n` cells joining the domain of cell `with`, or making one of their
    /// own ([`HOST`]).
    fn joining(&self, with: u32, n: usize) -> To {
        match self.tree.get().domain(with) {
            Some(domain) => To::Domain(domain, n),
            None => To::New(1, n),
        }
    }

    /// What cell `id`, using `used`, may still use of its memory limit,
    /// which is set aside for it; 0 without one.
    fn left(&self, id: u32, used: Limits) -> u64 {
        match self.tree.get().own(id) {
            Some(own) if own.memory != u64::MAX => own.memory.saturating_sub(used.memory),
            _ => 0,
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
    pub(super) fn ended(&mut self, f: &Finished) {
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

    /// Suspended cell `self.suspended[at]` ends: its handles go as a live
    /// cell's do (the tree names a cell without children in no
    /// [`Ended::gone`](rhizo_cap::Ended)), and its node ends at the
    /// next [`settle`](Self::settle).
    fn end_suspended(&mut self, at: usize) {
        let id = self.suspended[at].id;
        let (cpu_ns, aside) = self.drop_waiting(at);
        self.forget_signals(id);
        self.cell_left(id, Ending::Killed);
        self.ends.push(End { id, cpu_ns, aside });
    }

    /// Applies the ends of cells to the tree (design D3): the descendants
    /// that cascade end too (live ones killed, templates dropped, suspended
    /// ones reported killed in [`finished`](Self::finished)), and those
    /// promoted take their new domain and numbers. The CPU time those that
    /// ended used does not go back to the parent with their reservation.
    pub(super) fn settle(&mut self) {
        if self.settling || self.ends.is_empty() {
            return;
        }
        self.settling = true;
        while let Some(end) = self.ends.pop() {
            let (id, mut used, mut aside) = (end.id, end.cpu_ns, end.aside);
            let (parent, module) =
                (self.tree.get().get(id)).map_or((HOST, false), |n| (n.parent(), n.is_module()));
            let now = super::budgets::clock();
            let ended = self.tree_mut(|t| t.end(id, now, &mut fresh_domain));
            // Under a walk (design D1 of `tree-in-parts`) its node stays, and
            // its charges on its parent: what is set aside for it has to stay
            // too, for whoever opens walks. Nobody does yet.
            debug_assert!(
                match &ended {
                    Ok(_) => aside == 0 || self.tree.get().get(id).is_none(),
                    Err(e) => *e != TreeError::Closing,
                },
                "a walk's cell gives nothing back yet"
            );
            let Ok(ended) = ended else {
                shut_channels(&[id]);
                memory::RESERVE.release(aside);
                continue;
            };
            for &gone in &ended.gone {
                forget_network(gone);
                self.cell_left(gone, Ending::Killed);
                if let Some(at) = self.suspended.iter().position(|s| s.id == gone) {
                    let (cpu_ns, held) = self.drop_waiting(at);
                    (used, aside) = (used + cpu_ns, aside + held);
                    self.forget_signals(gone);
                    self.finished.push(Finished {
                        id: gone,
                        ending: Ending::Killed,
                        output: Vec::new(),
                        lost: 0,
                        short: None,
                        cpu_ns: 0,
                        #[cfg(feature = "ktest")]
                        cpus: 0,
                        #[cfg(feature = "ktest")]
                        peak: 0,
                        aside: 0,
                    });
                } else if let Some((cpu_ns, held)) = self.remove_template(gone) {
                    (used, aside) = (used + cpu_ns, aside + held);
                } else if let Some((live, _)) = self.take_to_end(gone) {
                    self.end(live, Ending::Killed);
                }
            }
            // With their last slices.
            if self.by_weight && !ended.owed.is_empty() {
                self.hand_down(&ended.owed);
            }
            // Those live until now, and those that ended before their
            // parent and were not looked at yet.
            if !ended.gone.is_empty() {
                self.ends.retain(|e| {
                    let gone = ended.gone.binary_search_by(|g| e.id.cmp(g)).is_ok();
                    if gone {
                        (used, aside) = (used + e.cpu_ns, aside + e.aside);
                    }
                    !gone
                });
            }
            if used > 0 && parent != HOST {
                self.tree_mut(|t| t.spend(parent, module, used));
            }
            for &(cell, why) in &ended.unfit {
                let detail = alloc::format!("not kept at its parent's end: {why}");
                crate::audit::caused(Kind::Ended, cell, 0, detail.as_bytes());
            }
            // Their former ancestors are no longer their trusted base: a
            // subtree whose handles would now break an exposure ceiling
            // (design D8), or whose check passes the bound of work the
            // promotions share (D10 of `park-idle-cells`), ends, as a
            // promotion asked for is refused.
            let mut refused = ended.refused;
            self.handles_admit_promoted(&ended.promoted, &mut refused);
            if refused.len() > 1 {
                refused.sort_unstable();
            }
            for &root in &ended.promoted {
                self.pause_if_stopped(root);
                self.adds_moved(root);
                let sub = self.tree.get().subtree(root).unwrap_or_default();
                // Under an ancestor with a CPU cap or an exclusive set it
                // stays in its domain (design D3 of `bound-promotion`).
                let to = self.tree.get().get(root).map_or(HOST, |n| n.parent());
                if to != HOST {
                    let detail = alloc::format!(
                        "under cell {to}, whose CPU cap or set it stays in, at its parent's end"
                    );
                    crate::audit::caused(Kind::Moved, root, 0, detail.as_bytes());
                }
                let admitted = refused.binary_search(&root).is_err();
                for cell in sub {
                    let more = self.sync(cell);
                    memory::RESERVE.add(more);
                    // It left its domain (design D21): a cell that cannot
                    // take private copies of what it shared there ends,
                    // suspended or not.
                    if !admitted || (to == HOST && !self.unshare(cell)) {
                        self.end_node(cell);
                    }
                }
            }
            // Its parent got its reservation back, less promoted ones: what
            // was still set aside for those that ended goes in the same step.
            let more = match any_handles() {
                true => self.sync_up_with_channels((id, &ended.gone), (parent, module)),
                false => self.sync_up(parent),
            };
            // A parent that ended too got nothing: its own end, whose record
            // `sync_up` found, gives all of it to the next one up.
            if aside != 0
                && let Some(end) = self.ends.iter_mut().find(|e| e.id == parent)
            {
                end.aside += core::mem::take(&mut aside);
            }
            memory::RESERVE.add(more - aside as i64);
            #[cfg(feature = "ktest")]
            MOST_FREE.fetch_max(memory::free_for_cells(), Ordering::Relaxed);
        }
        self.settling = false;
        self.release_held();
        self.reshare_ended();
        if self.reserved != Limits::ZERO {
            self.refresh_reserved();
        }
    }

    /// [`sync_up`](Self::sync_up) for `to.0`, to whose limit those of cell
    /// `ended.0` and its descendants `ended.1` went back, or to its module
    /// budget (`to.1`): it counts from the same step on the channels they
    /// made (design D1 and D5 of `channels-outlive-their-creator`). Without
    /// anybody to count them they take no more messages.
    #[inline(never)]
    fn sync_up_with_channels(&mut self, ended: (u32, &[u32]), (to, module): (u32, bool)) -> i64 {
        let all = || ended.1.iter().copied().chain([ended.0]);
        let mut hand_on = || {
            with_net(|net| {
                let channels = net.channels_mut();
                all().map(|c| channels.hand_on(c, to, module)).sum::<u32>()
            })
        };
        if to == HOST || self.templates.iter().any(|(c, ..)| c.id == to) {
            all().for_each(|c| shut_channels(&[c]));
        } else if module {
            // Without memory to note them, as without a parent.
            let live = self.tree.get().module_rooms(to) != 0 || {
                let made = with_net(|net| all().any(|c| net.channels().owned(c) != 0));
                made && self.tree_mut(|t| t.set_module_rooms(to, 1)).is_ok()
            };
            match live {
                true => {
                    hand_on();
                    self.count_module_rooms(to);
                }
                false => all().for_each(|c| shut_channels(&[c])),
            }
        } else {
            let more = self.sync_with(to, Some(&mut hand_on));
            // It ended too: they go on with its own end.
            hand_on();
            let above = self.tree.get().get(to).map_or(HOST, |n| n.parent());
            return more + self.sync_up(above);
        }
        self.sync_up(to)
    }

    /// Counts again what the channels of cell `id`'s ended modules hold of its
    /// module budget: one that ends tells nobody.
    pub(super) fn count_module_rooms(&mut self, id: u32) {
        if self.tree.get().module_rooms(id) != 0 {
            let n = with_net(|net| net.channels().in_budget(id));
            let rooms = u64::from(n) * rhizo_cap::ROOM;
            // It is noted already: that takes no memory.
            let _ = self.tree_mut(|t| t.set_module_rooms(id, rooms));
        }
    }

    /// The most frames free for cells after any of the ends applied since
    /// the last call: what another CPU may have seen between two of them.
    #[cfg(feature = "ktest")]
    pub fn most_free_between_ends() -> u64 {
        MOST_FREE.swap(0, Ordering::Relaxed)
    }

    /// Gives cell `id` (live or a template) what its node says: its number,
    /// domain, and as its quotas what it may use itself (its limits less its
    /// children's reservations). A suspended one gets them at its resume;
    /// what is set aside for it follows once the caller adds what this
    /// returns to the [`RESERVE`](memory::RESERVE), in one step with what
    /// the other cells of the same change return.
    #[must_use]
    fn sync(&mut self, id: u32) -> i64 {
        self.sync_with(id, None)
    }

    /// [`sync`](Self::sync), the cell counting besides, for its queues, the
    /// room of as many channels as `more` says. It is called while the cell
    /// does not run, which so takes back no room of a channel that ends
    /// before that room is counted for it; not at all if the cell ended.
    fn sync_with(&mut self, id: u32, more: Option<&mut dyn FnMut() -> u32>) -> i64 {
        let rooms = || more.map_or(0, |more| u64::from(more()) * rhizo_cap::ROOM);
        let tree = self.tree.get();
        let (Some(n), Some((own, budget))) = (tree.get(id), tree.own_with_modules(id)) else {
            return 0;
        };
        let (pid, domain) = (n.pid(), n.domain());
        let budget = budget / FRAME_SIZE;
        let held = tree.module_rooms(id).div_ceil(FRAME_SIZE);
        let apply = |cell: &mut Cell| {
            (cell.pid, cell.domain) = (pid, domain);
            let q = &mut cell.quota;
            (q.memory, q.cpu_ns, q.sockets) = (own.memory, own.cpu_ns, own.sockets);
        };
        let still = if let Some((cell, ..)) = self.templates.iter_mut().find(|(c, ..)| c.id == id) {
            apply(cell);
            // A root's pages are the host's, also once it is a child.
            Some((0, 0, n.is_root()))
        } else if let Some(s) = self.suspended.iter_mut().find(|s| s.id == id) {
            s.resized = true;
            Some((s.frames, s.queues, false))
        } else {
            None
        };
        if let Some((used, queues, root_template)) = still {
            let limit = own.memory / FRAME_SIZE;
            let moved = match self.held_aside.iter().find(|h| h.0 == id) {
                Some((_, meter)) => meter.move_limit(limit) + meter.move_budget(budget, held),
                None if limit < Quota::NONE.frames() && !root_template => {
                    let meter = Meter::new(used, u64::MAX);
                    meter.bring_queues(0, queues);
                    let more = meter.move_limit(limit) + meter.move_budget(budget, held);
                    self.held_aside.push((id, meter));
                    more
                }
                None => 0,
            };
            let Some(s) = self.suspended.iter_mut().find(|s| s.id == id) else {
                return moved;
            };
            let bytes = rooms();
            (s.heap, s.queues) = (s.heap + bytes, s.queues + bytes);
            return match self.held_aside.iter().find(|h| h.0 == id) {
                Some((_, meter)) if bytes != 0 => {
                    let more = meter.take_on(bytes);
                    s.frames = meter.used();
                    moved + more
                }
                _ => moved,
            };
        }
        let bundling = self.bundling;
        self.with_live(id, |live| {
            if !bundling
                && live.cell.domain != domain
                && let Some(s) = live.cell.signals.as_deref_mut()
            {
                signals::moved(s, &[(live.cell.pid, pid)]);
            }
            apply(&mut live.cell);
            let q = live.cell.quota;
            let limited = |frames: u64| frames < Quota::NONE.frames();
            if let Some(lazy) = &mut live.demand.lazy
                && limited(q.frames()) != limited(live.frames.limit())
            {
                // Its first limit counts the pages not restored yet.
                let ahead = if limited(q.frames()) { lazy.needs() } else { 0 };
                live.frames.expect(ahead);
            }
            let mut more =
                live.frames.move_limit(q.frames()) + live.frames.move_budget(budget, held);
            match rooms() {
                0 => {}
                bytes => more += live.frames.take_on(bytes),
            }
            live.fs.set_limits(q.files() as usize, q.sockets as usize);
            if has_policies() {
                let left = live.fs.sockets_left();
                with_net(|net| net.limit_closing_of(id, left));
            }
            more
        })
        .unwrap_or(0)
    }

    /// [`sync`](Self::sync) for cell `id` and each of its ancestors.
    #[must_use]
    fn sync_up(&mut self, mut id: u32) -> i64 {
        let mut more = 0;
        while id != HOST {
            more += self.sync(id);
            id = self.tree.get().get(id).map_or(HOST, |n| n.parent());
        }
        more
    }

    /// Sets the limits of cell `id` from the host, for its memory, CPU time
    /// and sockets from `quota` and its descendants from `cells`; the cell
    /// may then use them less its children's reservations. `false` if they
    /// do not fit its parent's budget or its children's reservations.
    pub(super) fn set_limits_from(&mut self, id: u32, quota: &Quota, cells: Option<u32>) -> bool {
        let Some(n) = self.tree.get().get(id) else {
            return false;
        };
        let limits = Limits {
            cells: cells.unwrap_or(n.limits().cells),
            ..root_limits(quota)
        };
        // What it holds already stays (spec `isolation`): only its children
        // count against the new limits.
        let (root, module, parent) = (n.is_root(), n.is_module(), n.parent());
        if module {
            self.count_module_rooms(parent);
        }
        let used = self.usage(parent);
        if root && !self.admits_root(id, limits) {
            return false;
        }
        let usage = |c: u32| if c == id { Limits::ZERO } else { used };
        if self
            .tree_mut(|t| t.set_limits(id, limits, Actor::Host, &usage))
            .is_err()
        {
            self.put_aside(0);
            return false;
        }
        let more = self.sync_up(id);
        self.put_aside(more);
        if root {
            self.refresh_reserved();
        }
        true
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

    /// Places cell `id`, which the host just made and which has no
    /// children, under `parent` (`HOST`: as the root of a new domain) with
    /// `spec` (protocol version 4: `run`, `load` and the fork of a
    /// template, design D14 of `add-cell-hierarchy`). Under a parent its
    /// limits are carved from the parent's free budget and its policies
    /// must be within the parent's; as a root, a limit `spec` leaves
    /// unlimited stays what it was. It never takes the number `skip` in
    /// its new domain (a copy's source's, design D22; 0 for none). Refused,
    /// with the cell back where it was, if the tree does not take it.
    ///
    /// Under a parent its CPU time counts from here, as a fork's: what a
    /// loaded file says it used is not the parent's to pay.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn place(&mut self, id: u32, parent: u32, spec: Spec, skip: u32) -> Result<(), TreeError> {
        self.place_used(id, parent, spec, skip)?;
        if parent != HOST {
            if let Some((cell, ..)) = self.templates.iter_mut().find(|(c, ..)| c.id == id) {
                cell.cpu_ns = 0;
            }
            self.with_live(id, |live| live.cell.cpu_ns = 0);
        }
        Ok(())
    }

    /// [`place`](Self::place), the cell keeping the CPU time it used: under
    /// this parent, both loaded from one bundle.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub(super) fn place_used(
        &mut self,
        id: u32,
        parent: u32,
        mut spec: Spec,
        skip: u32,
    ) -> Result<(), TreeError> {
        let n = self.tree.get().get(id).ok_or(TreeError::NotFound)?;
        if n.children() > 0 {
            return Err(TreeError::Invalid);
        }
        if parent != HOST && self.tree.get().get(parent).is_none() {
            return Err(TreeError::NotFound);
        }
        // An exclusive CPU set (design D17): CPUs the machine has, never
        // the boot CPU, and none another root's set holds.
        if parent == HOST
            && spec.cpus != 0
            && !super::shares::set_fits(self.tree.get(), id, spec.cpus)
        {
            // The control kernel audits the refusal as a tree denial.
            return Err(TreeError::Invalid);
        }
        let (old, old_pid) = (n.parent(), n.pid());
        let saved = self.tree.get().spec(id).ok_or(TreeError::NotFound)?;
        // Only a cell just made is placed, never a promoted one, whose
        // weight its end here would give back to its lender.
        debug_assert_eq!(self.tree.get().lender(id), HOST);
        // Into another domain (a root's is new), it first takes private
        // copies of what it shares, or stays (design D21).
        let domain = n.domain();
        if self.tree.get().domain(parent) != Some(domain) {
            self.unshare_subtree(id)?;
        }
        if parent == HOST {
            let (l, was) = (&mut spec.limits, saved.limits);
            l.memory = if l.memory == u64::MAX {
                was.memory
            } else {
                l.memory
            };
            l.cpu_ns = if l.cpu_ns == u64::MAX {
                was.cpu_ns
            } else {
                l.cpu_ns
            };
            l.sockets = if l.sockets == u32::MAX {
                was.sockets
            } else {
                l.sockets
            };
        }
        let plain = parent == HOST && super::shares::plain_root(&spec);
        let used = self.usage(parent);
        let capped = usize::from(spec.cpu_max != u32::MAX);
        let ready = self.ready(0, plain, move |h| Joins {
            enter: 0,
            to: h.joining(parent, 1),
            capped,
            plain,
            own: h.left(parent, used),
        })?;
        if parent == HOST && !self.admits_root(id, spec.limits) {
            return Err(TreeError::Budget);
        }
        // A leaf: allocates nothing.
        if let Err(e) = self.tree_mut(|t| t.end(id, 0, &mut fresh_domain)) {
            self.put_aside(0);
            return Err(e);
        }
        let placed = if parent == HOST {
            self.tree_mut(|t| t.add_root(id, spec, skip)).map(|_| ())
        } else {
            self.tree_mut(|t| t.add_child_unlike(id, parent, spec, Actor::Host, &|_| used, skip))
        };
        // A new edge in the tree passes the exposure check (design D8).
        let placed = placed.and_then(|()| match self.handles_admit(self.tree.get(), &[id]) {
            true => Ok(()),
            false => {
                let _ = self.tree_mut(|t| t.end(id, 0, &mut fresh_domain));
                Err(TreeError::Denied)
            }
        });
        if let Err(e) = placed {
            told(e, parent);
            // Back where it was, under the number it had.
            let _ = if old == HOST {
                self.tree_mut(|t| t.add_root(id, saved, u32::from(old_pid == 2)))
                    .map(|_| ())
            } else {
                let used = self.usage(old);
                self.tree_mut(|t| t.add_child_back(id, old, saved, &|_| used, old_pid))
            };
            let more = self.sync(id);
            self.put_aside(more);
            self.sync_networks(id);
            return Err(e);
        }
        self.reshare(ready);
        let mut more = self.sync(id);
        self.sync_networks(id);
        more += self.sync_up(parent);
        more += self.sync_up(old);
        self.put_aside(more);
        self.refresh_reserved();
        // A cell that never ran (placed before its first slice): its thread
        // takes its new number. One that ran, here or before a snapshot or
        // copy it came from, keeps its thread's, which its program may hold
        // (`Cell::ran`): neither its CPU time, which counts only under a
        // quota, nor the CPUs it ran on here tell.
        let pid = self.tree.get().get(id).map_or(0, |n| n.pid());
        self.with_live(id, |live| {
            let t = &live.cell.threads;
            if t.len() == 1 && t.current().tid == old_pid && !live.cell.ran {
                live.cell.renumber(pid);
            }
        });
        Ok(())
    }

    /// Sets cell `id`'s limits at `by`'s request (protocol version 4,
    /// `limits`): within its parent's free budget, and never below what it
    /// uses and its children reserved.
    #[cfg_attr(
        not(feature = "control"),
        allow(dead_code, reason = "used by the control kernel")
    )]
    pub fn set_tree_limits(&mut self, id: u32, limits: Limits, by: Actor) -> Result<(), TreeError> {
        let by = self.acting(by, id)?;
        let parent = self.tree.get().get(id).ok_or(TreeError::NotFound)?.parent();
        if parent == HOST && !self.admits_root(id, limits) {
            return Err(TreeError::Budget);
        }
        let (own, theirs) = (self.usage(id), self.usage(parent));
        let usage = |c: u32| if c == id { own } else { theirs };
        if let Err(e) = self.tree_mut(|t| t.set_limits(id, limits, by, &usage)) {
            self.put_aside(0);
            return Err(e);
        }
        let more = self.sync(id) + self.sync_up(parent);
        self.put_aside(more);
        self.refresh_reserved();
        Ok(())
    }

    /// The module policy of cell `id` as `ps` shows it: with the CPU time
    /// left of its budget (design D5 of `spend-module-cpu-time`).
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    pub fn modules_shown(&self, id: u32) -> Option<Box<rhizo_control::cell::Modules>> {
        let mut m = super::asks::wire_modules(self.tree().get(id)?.modules())?;
        m.cpu_ns = self.tree().module_budget(id)?.cpu_ns;
        Some(m)
    }

    /// Gives cell `id` module policy `policy` (design D3; only the host
    /// does once the cell is made): see `rhizo_cap::Tree::set_modules`.
    /// Its own budget loses the policy's.
    #[cfg_attr(
        not(any(feature = "control", feature = "ktest")),
        allow(dead_code, reason = "used by the control kernel and in-kernel tests")
    )]
    pub fn set_modules(
        &mut self,
        id: u32,
        policy: rhizo_cap::modules::Policy,
    ) -> Result<(), TreeError> {
        let used = self.usage(id);
        self.tree_mut(|t| t.set_modules(id, policy, rhizo_cap::Actor::Host, &|_| used))?;
        let more = self.sync(id);
        memory::RESERVE.add(more);
        Ok(())
    }

    /// Sets cell `id`'s egress policy and ceiling at `by`'s request
    /// (protocol version 4, `policy`): see `rhizo_cap::Tree::set_egress`.
    pub fn set_policy(
        &mut self,
        id: u32,
        egress: Egress,
        ceiling: Egress,
        by: Actor,
    ) -> Result<(), TreeError> {
        let by = self.acting(by, id)?;
        // A narrower ceiling must still hold what its cell's handles let
        // reach it (design D8): checked before it is made.
        let n = self.tree.get().get(id).ok_or(TreeError::NotFound)?;
        // Lowering the egress with the ceiling as it is needs no check
        // (design D10 of `park-idle-cells`): no edge and no ceiling
        // changes, and egresses only shrink, so whatever held holds. A
        // parent can always cut its child's network.
        let lowered = ceiling == *n.ceiling() && egress.within(n.egress());
        let change = self.tree.get().plan_egress(id, egress, ceiling, by)?;
        if !lowered {
            self.handles_admit_change(&change)?;
        }
        let sub = self.tree_mut(|t| t.make(change));
        // Enforced from now on (design D7): narrowed connections reset.
        self.sync_networks_of(&sub);
        Ok(())
    }

    /// Moves cell `id` under `to` (`HOST`: makes it a root) at `by`'s
    /// request (spec `cell-hierarchy`, re-parenting and promotion): see
    /// `rhizo_cap::Tree::reparent`. The cells whose budget, policy, domain
    /// or number changed get them.
    pub fn reparent(&mut self, id: u32, to: u32, by: Actor) -> Result<(), TreeError> {
        self.reparent_on(id, to, 0, by)
    }

    /// [`reparent`](Self::reparent), and made a root, the cell gets the
    /// exclusive CPU set `cpus` (design D17; 0: none), which only the host
    /// gives (control protocol version 5).
    pub fn reparent_on(&mut self, id: u32, to: u32, cpus: u64, by: Actor) -> Result<(), TreeError> {
        // The host's move can take an identifier for a new domain, again and
        // again: refused where making a cell is.
        if by == Actor::Host && !ids_below(CELL_IDS) {
            return Err(TreeError::NoMemory);
        }
        let n = self.tree.get().get(id).ok_or(TreeError::NotFound)?;
        if cpus != 0
            && (to != HOST
                || by != Actor::Host
                || !super::shares::set_fits(self.tree.get(), id, cpus))
        {
            return Err(TreeError::Invalid);
        }
        let (old, limits) = (n.parent(), n.limits());
        // The holder of a control handle moves the cell as its parent
        // would, and only under a parent it controls too (design D2).
        let asked = by;
        let by = self.acting(asked, id)?;
        if by != asked && to != HOST && !self.controls(asked, to) {
            return Err(TreeError::Denied);
        }
        // The move is checked whole first, the exposure check of the
        // handles included (design D8: a promoted cell's former ancestors
        // no longer count as its trusted base), so a refused move takes no
        // private copies. What may not happen is refused whatever memory
        // the kernel has free. Planned, not made on a copy of the tree
        // (design D9 of `park-idle-cells`): the tree keeps its contents
        // until the move is made.
        let used = self.usage(to);
        let mut counts = self.counts(id)?;
        let usage = |c| match counts.binary_search_by_key(&c, |c| c.id) {
            _ if c == to => used,
            Ok(at) => Limits {
                cpu_ns: counts[at].ns,
                ..Limits::ZERO
            },
            Err(_) => Limits::ZERO,
        };
        let now = super::budgets::clock();
        let plan = |h: &mut Self| {
            h.tree_room(|t| t.plan_reparent(id, to, by, &usage, now, &mut fresh_domain))
        };
        // A cell's move to a root is refused as its children are.
        let planned = match asked {
            Actor::Cell(cell) if to == HOST => self.taking_id(cell, plan)?,
            _ => plan(self),
        };
        // A cell's promotion refused by a limit names it (design D7 of
        // `bound-promotion`).
        if to == HOST && by != Actor::Host {
            let tree = self.tree.get();
            let limit = match planned {
                Err(TreeError::Denied) if !tree.in_module(id) => tree.cpu_holder(old).map(|h| {
                    alloc::format!("cell {h} above has a CPU cap or an exclusive CPU set")
                }),
                Err(TreeError::Budget) => Some("no part left of a CPU weight".into()),
                _ => None,
            };
            if let Some(limit) = limit {
                let detail = alloc::format!("promotion refused: {limit}");
                crate::audit::caused(Kind::Tree, id, 0, detail.as_bytes());
            }
        }
        let mut change = planned.inspect_err(|e| told(*e, to))?;
        if cpus != 0 {
            self.tree.get().plan_cpus(&mut change, cpus)?;
        }
        self.handles_admit_change(&change)?;
        let left = match to {
            HOST => self.limits_above(old),
            _ => String::new(),
        };
        // The host's promotion keeps the parent's limits: the new root's
        // whole reservation is new to the kernel (a parent's moves it).
        if to == HOST && by == Actor::Host && old != HOST && !self.admits(limits.reservation()) {
            return Err(TreeError::Budget);
        }
        let leaves = match to {
            HOST => old != HOST,
            _ => self.tree.get().domain(to) != self.tree.get().domain(id),
        };
        // The memory of the cell that asks; for the host, of the one moved.
        let whose = match by {
            Actor::Cell(cell) => cell,
            Actor::Host => id,
        };
        // A cell without children promoted with its weight whole.
        let plain = to == HOST
            && cpus == 0
            && !change.splits_weight()
            && super::shares::plain_as_root(self.tree.get(), id);
        // Leaving its domain, its subtree first takes private copies of
        // what it shares there, or the move is refused (design D21).
        let room = self.handles_room_to_move();
        let ready = match leaves {
            true => room.and_then(|()| self.unshare_subtree(id)),
            false => room,
        }
        .and_then(|()| {
            self.ready(0, plain, move |h| {
                let holds = h.usage(whose);
                let moved = h.tree.get().subtree(id).map_or(0, |s| s.len());
                Joins {
                    enter: 0,
                    to: h.joining(to, moved),
                    capped: 0,
                    plain,
                    own: h.left(whose, holds),
                }
            })
        });
        let ready = match ready {
            Ok(ready) => ready,
            Err(e) => {
                self.put_aside(0);
                return Err(e);
            }
        };
        // What changed is listed already: nothing to allocate for it.
        let sub = self.tree_mut(|t| t.make(change));
        if !sub.is_empty() {
            // Before the quotas, which fall by as much: a cell that runs
            // meanwhile is never over its own.
            self.each_count(&mut counts, |counted, paid| {
                *counted = counted.saturating_sub(*paid);
            });
        }
        self.reshare(ready);
        self.handles_moved(id);
        self.pause_if_stopped(id);
        self.adds_moved(id);
        if by == Actor::Host && !left.is_empty() {
            let detail = alloc::format!("by the host, leaving {left} of the cells above");
            crate::audit::record(Kind::Moved, id, 0, detail.as_bytes());
        }
        let mut more = 0;
        for &cell in &sub {
            more += self.sync(cell);
        }
        self.sync_networks_of(&sub);
        more += self.sync_up(old);
        more += self.sync_up(to);
        self.put_aside(more);
        self.refresh_reserved();
        Ok(())
    }

    /// The cells of `id`'s subtree that used CPU time, in order, with how
    /// much (design D7 of `spend-module-cpu-time`).
    fn counts(&mut self, id: u32) -> Result<Vec<Count>, TreeError> {
        let sub = self.tree.get().subtree(id)?;
        let mut counts = Vec::new();
        (counts.try_reserve_exact(sub.len())).map_err(|_| TreeError::NoMemory)?;
        counts.extend(sub.iter().map(|&id| Count {
            id,
            ns: 0,
            found: false,
        }));
        counts.sort_unstable_by_key(|c| c.id);
        self.each_count(&mut counts, |counted, ns| *ns = *counted);
        counts.retain(|c| c.ns != 0);
        Ok(counts)
    }

    /// Calls `f` with the CPU time counted for each cell of `cells`, wherever
    /// its count is until its end is applied to the tree, and with its `ns`.
    /// One pass over those suspended, the templates and the ends, however
    /// many `cells` are.
    fn each_count(&mut self, cells: &mut [Count], f: impl Fn(&mut u64, &mut u64)) {
        cells.iter_mut().for_each(|c| c.found = false);
        let visit = |cells: &mut [Count], id: u32, counted: &mut u64| {
            if let Ok(at) = cells.binary_search_by_key(&id, |c| c.id) {
                f(counted, &mut cells[at].ns);
                cells[at].found = true;
            }
        };
        for s in &mut self.suspended {
            visit(cells, s.id, &mut s.cpu_ns);
        }
        for (cell, ..) in &mut self.templates {
            visit(cells, cell.id, &mut cell.cpu_ns);
        }
        for c in cells.iter_mut().filter(|c| !c.found) {
            let live = self.with_live(c.id, |live| f(&mut live.cell.cpu_ns, &mut c.ns));
            c.found = live.is_some();
        }
        if cells.iter().all(|c| c.found) {
            return;
        }
        self.gather(); // the rest ended, maybe on another CPU
        for e in &mut self.ends {
            if let Ok(at) = cells.binary_search_by_key(&e.id, |c| c.id)
                && !cells[at].found
            {
                f(&mut e.cpu_ns, &mut cells[at].ns);
            }
        }
    }

    /// The limits of `at` and its ancestors that a cell below them no
    /// longer has once the host makes it a root (design D7 of
    /// `bound-promotion`), for its audit record.
    fn limits_above(&self, mut at: u32) -> String {
        let tree = self.tree.get();
        let mut has = [false; 3];
        while let Some(n) = tree.get(at) {
            has[0] |= tree.deadline(at, 0).is_some();
            has[1] |= n.cpu_max() != u32::MAX;
            has[2] |= n.cpus() != 0;
            at = n.parent();
        }
        let names = ["the deadline", "the CPU cap", "the exclusive CPU set"];
        let named = names.iter().zip(has).filter(|(_, h)| *h);
        named.map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
    }

    /// Ends cell `id` and its whole subtree at `by`'s request, whatever
    /// their policy for when a parent ends (spec `control-plane`, subtree
    /// kill): live cells are killed, templates dropped and suspended ones
    /// reported killed in [`finished`](Self::finished).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn kill_tree(&mut self, id: u32, by: Actor) -> Result<(), TreeError> {
        if !self.controls(by, id) {
            return Err(self.refusal(id));
        }
        let sub = self.tree.get().subtree(id)?;
        for &cell in sub.iter().rev() {
            self.end_node(cell);
        }
        Ok(())
    }

    /// Suspends every live cell of `id`'s subtree at `by`'s request (spec
    /// `cell-hierarchy`: ownership is not scheduling, so only on request);
    /// returns each suspended cell's identifier and snapshot. A cell that
    /// [`suspend`](Host::suspend) refuses keeps running: one whose snapshot
    /// does not fit, or one holding a handle's `O_PATH` descriptor.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn suspend_tree(&mut self, id: u32, by: Actor) -> Result<Vec<(u32, Snapshot)>, TreeError> {
        if !self.controls(by, id) {
            return Err(self.refusal(id));
        }
        let sub = self.tree.get().subtree(id)?;
        let mut out = Vec::new();
        for cell in sub {
            if let Some(snapshot) = self.suspend(cell) {
                out.push((cell, snapshot));
            }
        }
        Ok(out)
    }

    /// Why `by` was refused an operation on cell `id`.
    fn refusal(&self, id: u32) -> TreeError {
        match self.tree.get().get(id) {
            Some(_) => TreeError::Denied,
            None => TreeError::NotFound,
        }
    }

    /// Ends cell `id` alone, wherever it is (its children are ended first
    /// by [`kill_tree`](Self::kill_tree)).
    pub(super) fn end_node(&mut self, id: u32) {
        if let Some(at) = self.suspended.iter().position(|s| s.id == id) {
            self.end_suspended(at);
            self.finished.push(Finished {
                id,
                ending: Ending::Killed,
                output: Vec::new(),
                lost: 0,
                short: None,
                cpu_ns: 0,
                #[cfg(feature = "ktest")]
                cpus: 0,
                #[cfg(feature = "ktest")]
                peak: 0,
                aside: 0,
            });
            self.settle();
        } else if !self.drop_template(id) {
            self.kill(id);
        }
    }
}
