//! The ownership tree (design D1 to D4 of `add-cell-hierarchy`).

use crate::limits::{
    CHILDREN_MAX, DEPTH_MAX, LABEL_MAX, RULES_MAX, WEIGHT_DEFAULT, WEIGHT_MAX, WEIGHT_MIN,
};
use crate::{Egress, Error, Rule, alloc_point, modules, reserve};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::num::NonZeroU32;

mod budgets;
mod crews;
mod families;
mod lag;
mod promote;
use budgets::{Extra, Unseen};
pub use budgets::{NetBudget, OnDeadline, Touched};
pub use families::Asked;
use families::Family;
use lag::Lag;
pub use lag::Standing;
pub use promote::Kept;

/// The parent of a root: the host, which is not a cell.
pub const HOST: u32 = 0;

/// The number of a new domain's root and the next one, never `skip`.
fn first_numbers(skip: u32) -> (u32, u32) {
    if skip == 1 { (2, 3) } else { (1, 2) }
}

/// Who asks for a tree operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    /// The host: authority over every cell.
    Host,
    /// A cell: authority over its descendants only (design D2).
    Cell(u32),
}

/// What a cell may use: memory in bytes, CPU time in nanoseconds, sockets,
/// and descendants. `u64::MAX` or `u32::MAX` is no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub memory: u64,
    pub cpu_ns: u64,
    pub sockets: u32,
    pub cells: u32,
}

/// Why a snapshot may not wait for a parent ([`Tree::may_wait`]): `cell`
/// has no room for it beside the `waiting`. With `own`, `cell` is the
/// parent and `room` its free budget; else `room` is the limit of `cell`
/// over what waits in its subtree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waits {
    Refused(Error),
    Cells {
        cell: u32,
        own: bool,
        room: u32,
        waiting: u32,
    },
    Memory {
        cell: u32,
        own: bool,
        room: u64,
        waiting: u64,
    },
}

impl Limits {
    pub const UNLIMITED: Self = Self {
        memory: u64::MAX,
        cpu_ns: u64::MAX,
        sockets: u32::MAX,
        cells: u32::MAX,
    };
    pub const ZERO: Self = Self {
        memory: 0,
        cpu_ns: 0,
        sockets: 0,
        cells: 0,
    };

    /// Whether a cell with these limits may have children: memory, sockets
    /// and descendants all bounded (design D4, no fork bombs).
    fn bounded(&self) -> bool {
        self.memory != u64::MAX && self.sockets != u32::MAX && self.cells != u32::MAX
    }

    /// What a root with these limits reserves of the kernel's (design D4,
    /// roots and admission; [`Tree::reserved_roots`]): nothing without a
    /// memory limit; otherwise its memory and socket limits and one cell
    /// with its descendant limit, a socket or descendant limit left
    /// unlimited counting nothing.
    pub fn reservation(&self) -> Self {
        if self.memory == u64::MAX {
            return Self::ZERO;
        }
        let bounded = |l: u32| if l == u32::MAX { 0 } else { l };
        Self {
            memory: self.memory,
            cpu_ns: 0,
            sockets: bounded(self.sockets),
            cells: bounded(self.cells).saturating_add(1),
        }
    }

    /// What a child with these limits takes from its parent: its limits,
    /// and one descendant more than its own descendant limit.
    fn charge(&self) -> Self {
        Self {
            cells: self.cells.saturating_add(1),
            ..*self
        }
    }

    fn zip(a: Self, b: Self, f64: impl Fn(u64, u64) -> u64, f32: impl Fn(u32, u32) -> u32) -> Self {
        Self {
            memory: f64(a.memory, b.memory),
            cpu_ns: f64(a.cpu_ns, b.cpu_ns),
            sockets: f32(a.sockets, b.sockets),
            cells: f32(a.cells, b.cells),
        }
    }

    fn add(self, b: Self) -> Self {
        Self::zip(self, b, u64::saturating_add, u32::saturating_add)
    }

    /// `self - b` where `self` is a limit: no limit stays no limit.
    pub(crate) fn left(self, b: Self) -> Self {
        Self::zip(
            self,
            b,
            |l, x| {
                if l == u64::MAX {
                    l
                } else {
                    l.saturating_sub(x)
                }
            },
            |l, x| {
                if l == u32::MAX {
                    l
                } else {
                    l.saturating_sub(x)
                }
            },
        )
    }

    /// Whether `self` (what is asked) fits in `room` on every bounded field.
    fn fits(self, room: Self) -> bool {
        (room.memory == u64::MAX || self.memory <= room.memory)
            && (room.cpu_ns == u64::MAX || self.cpu_ns <= room.cpu_ns)
            && (room.sockets == u32::MAX || self.sockets <= room.sockets)
            && (room.cells == u32::MAX || self.cells <= room.cells)
    }
}

/// `ns` of CPU time and nothing else.
pub(crate) fn cpu(ns: u64) -> Limits {
    Limits {
        cpu_ns: ns,
        ..Limits::ZERO
    }
}

/// How a child's limits come from its parent's: only `Reserved`, in full,
/// at creation (the user's decision 1), except a process's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Reserved,
    /// A process (design D1 of `add-cell-processes`): it has no limits,
    /// policies or grants of its own, but its lead's, its parent
    /// ([`Tree::party`]). It takes one descendant of that one's limits.
    Crew,
}

/// What happens to a cell when its parent ends (design D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnParentEnd {
    /// It ends too, with its descendants.
    #[default]
    Cascade,
    /// It becomes a root with its subtree.
    Promote,
}

/// A cell's label: at most [`LABEL_MAX`] bytes of `[A-Za-z0-9._-]`,
/// shared by the copies of a cell (no allocation to copy one).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Label(Option<Arc<[u8]>>);

impl Label {
    /// The label `bytes`, or [`Error::Invalid`].
    #[inline]
    pub fn new(bytes: &[u8]) -> Result<Self, Error> {
        let ok = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-');
        if bytes.len() > LABEL_MAX || !bytes.iter().all(ok) {
            return Err(Error::Invalid);
        }
        if bytes.is_empty() {
            return Ok(Self(None));
        }
        alloc_point()?;
        Ok(Self(Some(Arc::from(bytes))))
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_deref().unwrap_or_default()
    }
}

/// What the creator of a cell decides for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub limits: Limits,
    pub on_parent_end: OnParentEnd,
    /// Whether it may have processes, the lead of a crew (design D1 of
    /// `add-cell-processes`): decided here for good, and for its copies.
    pub procs: bool,
    pub egress: Egress,
    /// Its exposure ceiling (design D8); `None` takes the egress policy.
    pub ceiling: Option<Egress>,
    pub label: Label,
    /// CPU weight, from [`WEIGHT_MIN`] to [`WEIGHT_MAX`] (design D23).
    pub weight: u16,
    /// CPU cap for the whole subtree in thousandths of a CPU (`u32::MAX`:
    /// the parent's, or none for a root), at most the parent's (design D23).
    pub cpu_max: u32,
    /// An exclusive CPU set, one bit per CPU, roots only (design D17; 0:
    /// none).
    pub cpus: u64,
    /// Its module policy (design D3 of `add-cell-modules`): its budget is
    /// carved from its limits, and under a parent it is within the
    /// parent's.
    pub modules: modules::Policy,
    /// How much CPU time of that budget is spent already, by the modules of
    /// the cell this is the spec of ([`Tree::spec`]).
    pub modules_spent: u64,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            limits: Limits::UNLIMITED,
            on_parent_end: OnParentEnd::Cascade,
            procs: false,
            egress: Egress::None,
            ceiling: None,
            label: Label::default(),
            weight: WEIGHT_DEFAULT,
            cpu_max: u32::MAX,
            cpus: 0,
            modules: modules::Policy::EMPTY,
            modules_spent: 0,
        }
    }
}

/// A cell's policies: egress (design D7), exposure ceiling (D8), label,
/// CPU weight (D23; its cap is in its node), exclusive CPU set (D17) and
/// module policy (design D3 of `add-cell-modules`). Shared by the
/// cells that have the same ones (a cell's copies, every cell with the
/// defaults) and replaced, never changed, so a socket can keep the policy
/// it was made under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub egress: Egress,
    pub ceiling: Egress,
    pub label: Label,
    pub weight: u16,
    pub cpus: u64,
    pub modules: modules::Policy,
}

impl Policy {
    /// What a cell gets when its creator decides nothing.
    const DEFAULT: Self = Self {
        egress: Egress::None,
        ceiling: Egress::None,
        label: Label(None),
        weight: WEIGHT_DEFAULT,
        cpus: 0,
        modules: modules::Policy::EMPTY,
    };
}

/// One cell in the tree: a running or suspended cell, or a template. Small,
/// since the kernel keeps one per cell: its policies are shared, and what
/// its children reserved is summed from them when asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    id: u32,
    parent: u32,
    first_child: u32,
    next_sibling: u32,
    domain: u32,
    pid: u32,
    /// The CPU cap of its subtree (design D23), here so that lowering it
    /// takes no memory (design D4 of `share-narrowed-policies`).
    cpu_max: u32,
    children: u16,
    /// Its depth, or [`GONE`], with [`PROMOTES`], [`PROCS`] and [`CREW`]:
    /// read and written through [`level`](Self::level),
    /// [`on_parent_end`](Self::on_parent_end), their setters,
    /// [`procs`](Self::procs) and [`mode`](Self::mode) only.
    place: u8,
    /// [`MODULE`], [`MODULED`], and the bits of the walks over a subtree
    /// ([`SEALED`], [`CLOSING`], [`PENDING`], [`DEAD`]).
    flags: u8,
    limits: Limits,
    policy: Arc<Policy>,
}

/// A module child: its limits are carved from its parent's module budget,
/// not from the rest of its limits.
const MODULE: u8 = 1;
/// Its module policy is not the empty one: what has no module policy skips
/// every module check, at no cost.
const MODULED: u8 = 1 << 1;
/// The top of a walk over its subtree (design D1 of `tree-in-parts`):
/// nothing is added to the subtree, moved in or out, or given new limits,
/// egress or CPU set; a cell that ends in it leaves a dead node.
const SEALED: u8 = 1 << 2;
/// A sealed top whose walk has marked it: its cells stop (design D3).
const CLOSING: u8 = 1 << 3;
/// The top of a kill or an end that waits for memory for its walk (design
/// D5): a seal for what it refuses.
const PENDING: u8 = 1 << 4;
/// A cell that ended under a sealed top: no cell behind it, its children
/// still under it and its charges on its parent, until its walk reaches
/// it.
const DEAD: u8 = 1 << 5;
/// A promoted top whose subtree's depths, domain, numbers and caps wait
/// for its walk (design D2 of `tree-in-parts`, [`lag::Lag`]).
const LAG: u8 = 1 << 6;
/// Below a [`LAG`] top: its walk applied this cell, and every one below.
const DONE: u8 = 1 << 7;
/// The bits that make a node a top.
const TOP: u8 = SEALED | CLOSING | PENDING;

// The kernel keeps one node per cell (`cell.idle_bytes`), and copies one
// at each fork: it stays within a cache line.
const _: () = assert!(core::mem::size_of::<Node>() <= 64);

impl Node {
    /// The cell's identifier in the kernel.
    pub fn id(&self) -> u32 {
        self.id
    }
    /// Its parent, [`HOST`] for a root.
    pub fn parent(&self) -> u32 {
        self.parent
    }
    pub fn is_root(&self) -> bool {
        self.parent == HOST
    }
    /// Its newest child, [`HOST`] if none (the order of
    /// [`Tree::children`]).
    pub(crate) fn first_child(&self) -> u32 {
        self.first_child
    }
    /// The next child of its parent, [`HOST`] after the last.
    pub(crate) fn next_sibling(&self) -> u32 {
        self.next_sibling
    }
    pub fn limits(&self) -> Limits {
        self.limits
    }
    pub fn mode(&self) -> Mode {
        match self.place & CREW {
            0 => Mode::Reserved,
            _ => Mode::Crew,
        }
    }
    /// Whether it may have processes; every process may.
    pub fn procs(&self) -> bool {
        self.place & PROCS != 0
    }
    pub fn on_parent_end(&self) -> OnParentEnd {
        match self.place & PROMOTES {
            0 => OnParentEnd::Cascade,
            _ => OnParentEnd::Promote,
        }
    }
    fn set_on_parent_end(&mut self, policy: OnParentEnd) {
        self.place = self.place & !PROMOTES | place(0, policy);
    }
    /// Its depth as stored, which a promotion may still have to lower
    /// ([`Tree::standing`]).
    fn level(&self) -> u8 {
        self.place & LEVEL
    }
    fn set_level(&mut self, depth: u8) {
        self.place = self.place & !LEVEL | place(depth, OnParentEnd::Cascade);
    }
    fn is_gone(&self) -> bool {
        self.place == GONE // [`Tree::bury`] leaves no other bit
    }
    pub fn egress(&self) -> &Egress {
        &self.policy.egress
    }
    pub fn ceiling(&self) -> &Egress {
        &self.policy.ceiling
    }
    pub fn label(&self) -> &Label {
        &self.policy.label
    }
    pub fn weight(&self) -> u16 {
        self.policy.weight
    }
    /// The CPU cap of a root, which waits for no promotion's record; `None`
    /// for a child, whose cap its tree reads ([`Tree::standing`]).
    pub fn root_cap(&self) -> Option<u32> {
        self.is_root().then_some(self.cpu_max)
    }
    pub fn cpus(&self) -> u64 {
        self.policy.cpus
    }
    /// How many children it has.
    pub fn children(&self) -> u16 {
        self.children
    }
    /// Its module policy.
    pub fn modules(&self) -> &modules::Policy {
        &self.policy.modules
    }
    /// Whether it is a module child, carved from its parent's module
    /// budget.
    pub fn is_module(&self) -> bool {
        self.flags & MODULE != 0
    }
    fn moduled(&self) -> bool {
        self.flags & MODULED != 0
    }
    fn set(&mut self, bit: u8, on: bool) {
        match on {
            true => self.flags |= bit,
            false => self.flags &= !bit,
        }
    }
    /// Whether it is the top of a walk: sealed, closing or pending.
    pub fn is_sealed(&self) -> bool {
        self.flags & TOP != 0
    }
    /// Whether its walk has marked it: its cells stop.
    pub fn is_closing(&self) -> bool {
        self.flags & CLOSING != 0
    }
    /// Whether it is the top of a kill or an end waiting for memory.
    pub fn is_pending(&self) -> bool {
        self.flags & PENDING != 0
    }
    /// Whether its cell ended under a sealed top, its node kept for the
    /// walk.
    pub fn is_dead(&self) -> bool {
        self.flags & DEAD != 0
    }
}

/// The fields [`Tree::standing`] reads, as they are stored, for this
/// crate's tests: outside it nothing reads them past a promotion that lags.
#[cfg(test)]
impl Node {
    pub(crate) fn depth(&self) -> u8 {
        self.level()
    }
    pub(crate) fn domain(&self) -> u32 {
        self.domain
    }
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }
    pub(crate) fn cpu_max(&self) -> u32 {
        self.cpu_max
    }
    pub(crate) fn policy(&self) -> &Arc<Policy> {
        &self.policy
    }
}

/// What [`Tree::end`] did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ended {
    /// The descendants that ended with the cell (those whose policy was
    /// to cascade, below cells that ended), newest first.
    pub gone: Vec<u32>,
    /// The cells kept, with their subtrees: each a root now, in a new
    /// domain and numbered again, or a child of the nearest living
    /// ancestor with a CPU cap or an exclusive CPU set, in its domain.
    pub promoted: Vec<u32>,
    /// The cells that were to be kept and ended (their subtrees are in
    /// `gone`), with why.
    pub unfit: Vec<(u32, &'static str)>,
    /// Of each cell that was to be kept below capped ones that ended: such a
    /// capped cell, the kept one, and how many share what the first owes.
    pub owed: Vec<(u32, u32, u32)>,
    /// Empty, with room for as many cells as `promoted`, made before the
    /// tree changed: for the kernel to list those of `promoted` it refuses
    /// without allocating once the cells ended.
    pub refused: Vec<u32>,
}

/// A move or a narrowing of a subtree, checked whole and not yet made
/// ([`Tree::plan_reparent`], [`Tree::plan_egress`]). [`Tree::make`] makes
/// it without failing or allocating, and [`Grants::admits_change`] checks
/// the handles against the tree as it would leave it, so refusing one
/// needs no copy of the tree (design D9 of `park-idle-cells`). Made only
/// on the tree it was planned on, unchanged since.
///
/// [`Grants::admits_change`]: crate::Grants::admits_change
#[derive(Debug)]
pub struct Change {
    top: u32,
    /// The subtree that changes, its top first (empty: nothing does).
    sub: Vec<u32>,
    /// The CPU time each of `sub` used, spent before it moves (design D7 of
    /// `spend-module-cpu-time`); empty if none used any.
    used: Vec<u64>,
    /// The subtree's policies after the change, in its order: of all its
    /// cells, of its top alone, or of none if they stay as they are.
    policies: Vec<Arc<Policy>>,
    /// `sub` sorted, each with its place there, while `policies` is not
    /// empty: the new policies looked up by cell.
    places: Vec<(u32, u32)>,
    moved: Option<Move>,
    /// The top's policies with its exclusive CPU set, if that changes.
    cpus: Option<Arc<Policy>>,
}

/// Where a moved subtree goes.
#[derive(Debug)]
struct Move {
    to: u32,
    by: Actor,
    /// When it was planned, for the deadline a promoted cell keeps.
    now: u64,
    /// The top's depth there.
    depth: u8,
    /// The cap there: every cell of the subtree gets the smaller of its own
    /// and this.
    cap: u32,
    /// The domain it joins, if it leaves its own.
    domain: Option<u32>,
    /// Promoted at a cell's request: its root, and the policies of both
    /// with their parts of the root's weight.
    split: Option<(u32, Arc<Policy>, Arc<Policy>)>,
}

impl Change {
    /// Whether the cell it promotes takes a part of its root's CPU weight.
    pub fn splits_weight(&self) -> bool {
        self.moved.as_ref().is_some_and(|m| m.split.is_some())
    }

    /// A change of cell `id` that changes nothing.
    fn none(id: u32) -> Self {
        Self {
            top: id,
            sub: Vec::new(),
            used: Vec::new(),
            policies: Vec::new(),
            places: Vec::new(),
            moved: None,
            cpus: None,
        }
    }

    /// The cells whose ancestors or policies change: the subtree, its top
    /// first.
    pub fn cells(&self) -> &[u32] {
        &self.sub
    }
}

/// Whether `p` is within `egress` and `ceiling` already, for a cell below
/// one with these.
fn stays(p: &Policy, egress: &Egress, ceiling: &Egress) -> bool {
    p.egress.stays_below(egress) && p.ceiling.stays_below(ceiling) && p.cpus == 0
}

/// The cells of `sub` whose `policies` change, sorted, with each one's
/// place in it.
fn places(sub: &[u32], policies: &[Arc<Policy>], hold: Room) -> Result<Vec<(u32, u32)>, Error> {
    let mut places = Vec::new();
    if !policies.is_empty() {
        ask(hold, policies.len() * size_of::<(u32, u32)>())?;
        reserve(&mut places, policies.len())?;
        places.extend(
            sub[..policies.len()]
                .iter()
                .enumerate()
                .map(|(k, &c)| (c, k as u32)),
        );
        places.sort_unstable();
    }
    Ok(places)
}

/// What the exposure check reads of the tree (design D8): the tree as it
/// is, or as a [`Change`] would leave it ([`After`]). A walk is compiled
/// for each, so the tree as it is pays nothing for the other.
pub(crate) trait Shape<'a>: Copy {
    /// The tree as it is.
    fn tree(self) -> &'a Tree;
    /// Cell `x`'s place among the tree's nodes, below
    /// [`places`](Self::places): a key for marks kept by cell.
    fn place(self, x: u32) -> usize {
        self.tree().index(x).expect("a cell of the tree")
    }
    /// How many places the tree's nodes take.
    fn places(self) -> usize {
        self.tree().nodes.len()
    }
    /// Cell `x`'s parent ([`HOST`] for a root).
    fn parent(self, x: u32) -> u32;
    /// Cell `x`'s children.
    fn children(self, x: u32) -> impl Iterator<Item = u32> + 'a;
    /// Whether `a` is a strict ancestor of `b`.
    fn is_ancestor(self, a: u32, b: u32) -> bool;
    fn egress(self, x: u32) -> &'a Egress;
    fn ceiling(self, x: u32) -> &'a Egress;
    /// The cells with an egress and with a ceiling, counted; the steps
    /// it took.
    fn policed(self) -> (Policed, u32);
}

impl<'a> Shape<'a> for &'a Tree {
    fn tree(self) -> &'a Tree {
        self
    }

    fn parent(self, x: u32) -> u32 {
        self.node(x).parent
    }

    fn children(self, x: u32) -> impl Iterator<Item = u32> + 'a {
        Tree::children(self, x)
    }

    fn is_ancestor(self, a: u32, b: u32) -> bool {
        Tree::is_ancestor(self, a, b)
    }

    fn egress(self, x: u32) -> &'a Egress {
        self.node(x).egress()
    }

    fn ceiling(self, x: u32) -> &'a Egress {
        self.node(x).ceiling()
    }

    fn policed(self) -> (Policed, u32) {
        (self.policed, 0)
    }
}

/// The tree as a [`Change`] would leave it, for the exposure check
/// (design D8): parents, children and egress policies looked up through
/// the change.
#[derive(Clone, Copy)]
pub(crate) struct After<'a> {
    tree: &'a Tree,
    change: &'a Change,
}

impl<'a> After<'a> {
    pub(crate) fn new(tree: &'a Tree, change: &'a Change) -> Self {
        Self { tree, change }
    }

    /// The moved cell and its new parent.
    fn moved(self) -> Option<(u32, u32)> {
        let c = self.change;
        c.moved.as_ref().map(|m| (c.top, m.to))
    }

    fn policy(self, x: u32) -> &'a Policy {
        let c = self.change;
        match c.places.binary_search_by_key(&x, |p| p.0) {
            Ok(at) => &c.policies[c.places[at].1 as usize],
            Err(_) => &self.tree.node(x).policy,
        }
    }
}

impl<'a> Shape<'a> for After<'a> {
    fn tree(self) -> &'a Tree {
        self.tree
    }

    fn parent(self, x: u32) -> u32 {
        match self.moved() {
            Some((top, to)) if top == x => to,
            _ => self.tree.node(x).parent,
        }
    }

    fn children(self, x: u32) -> impl Iterator<Item = u32> + 'a {
        let (top, to) = self.moved().unwrap_or((HOST, HOST));
        let came = (x == to && top != HOST).then_some(top);
        self.tree.children(x).filter(move |&c| c != top).chain(came)
    }

    fn is_ancestor(self, a: u32, b: u32) -> bool {
        let mut at = b;
        while a != HOST && self.tree.get(at).is_some() {
            at = self.parent(at);
            if at == a {
                return true;
            }
        }
        false
    }

    fn egress(self, x: u32) -> &'a Egress {
        &self.policy(x).egress
    }

    fn ceiling(self, x: u32) -> &'a Egress {
        &self.policy(x).ceiling
    }

    /// The tree's counts with the change's policies in place of the
    /// subtree's: a step per cell of the subtree.
    fn policed(self) -> (Policed, u32) {
        let mut policed = self.tree.policed;
        let c = self.change;
        for (&x, p) in c.sub.iter().zip(&c.policies) {
            policed.tally(&self.tree.node(x).policy, false);
            policed.tally(p, true);
        }
        (policed, c.policies.len() as u32)
    }
}

/// One past the last number a domain gives: numbers are positive `pid_t`s
/// (change `bound-domain-numbers`).
const NUMBERS_END: u32 = 1 << 31;

/// The number a cell gets in the domain it joins.
#[derive(Clone, Copy)]
enum Number {
    /// The next, never the one given (0: any).
    Unlike(u32),
    /// The one given, which it had there before.
    Again(u32),
}

/// A domain's numbering: the number the next cell to join it gets, and
/// how many cells it has (it goes with its last).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Domain {
    id: u32,
    next_pid: u32,
    members: u32,
    /// The first of the domains it shares its count of requests with
    /// ([`Family`]).
    family: u32,
}

/// The ownership tree of a kernel's cells (design D1), ordered by
/// identifier. A domain (the tenant, design D13) holds one root or more:
/// a root the host made, and the roots copied from its cells.
///
/// A cell that leaves the tree leaves a gone node in its place (depth
/// [`GONE`]), dropped with the others once they outnumber the cells: the
/// kernel ends and resumes cells among thousands, and closing the gap at
/// once moved every node after it (change `fix-tree-removal`).
#[derive(Debug, Clone)]
pub struct Tree {
    nodes: Vec<Node>,
    /// Every domain with a cell, by identifier.
    domains: Vec<Domain>,
    /// What their cells asked for, by family: only of those with a request
    /// or a second domain.
    families: Vec<Family>,
    /// Gone nodes among `nodes`.
    gone: usize,
    /// The default policies, shared by every cell that has them.
    default: Arc<Policy>,
    /// Network budgets and deadlines, by identifier: only of the cells
    /// that have one (design D1 and D3 of `add-budgets-v2`), so a node
    /// stays within a cache line and a tree without any pays one test.
    extras: Vec<Extra>,
    /// How many of them have a network budget.
    nets: u32,
    /// What the sockets follow of them (module `budgets`).
    unseen: Unseen,
    /// Roots without a memory limit: the cells of the kernel's table no
    /// reservation holds (design D4 of `add-cell-hierarchy`). Every other
    /// cell is a reserved root or below one, within what it reserved.
    unreserved: u32,
    /// Most roots without a memory limit the tree takes
    /// ([`set_room`](Self::set_room)).
    room: u32,
    /// The cells whose egress is not `None`, and those whose ceiling is
    /// not `Full`: with none of either, no exposure can leave a ceiling
    /// (design D10 of `park-idle-cells`, the check's fast path).
    policed: Policed,
    /// Nodes that are the top of a walk (sealed, closing or pending): with
    /// none, no look up the parents is needed (design D1 of
    /// `tree-in-parts`).
    tops: u32,
    /// Whether a cell that may have processes ever entered: without one, who
    /// asks for them pays one test.
    leads: bool,
    /// Promoted subtrees waiting for their walk, by top (design D2).
    lags: Vec<Lag>,
    /// The domain cells last left for another ([`take_left`](Self::take_left)).
    left: u32,
}

/// How many cells have an egress other than `None`, and a ceiling other
/// than `Full` (counted in [`Tree::policed`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Policed {
    egress: u32,
    ceiling: u32,
}

impl Policed {
    /// Counts `p` in (`true`) or out.
    fn tally(&mut self, p: &Policy, into: bool) {
        // The variants alone: no rules compared.
        let (e, c) = (
            u32::from(!matches!(p.egress, Egress::None)),
            u32::from(!matches!(p.ceiling, Egress::Full)),
        );
        match into {
            true => (self.egress, self.ceiling) = (self.egress + e, self.ceiling + c),
            false => (self.egress, self.ceiling) = (self.egress - e, self.ceiling - c),
        }
    }

    /// Whether no exposure can leave a ceiling: no cell sends anywhere, or
    /// every ceiling holds everything.
    pub(crate) fn none(self) -> bool {
        self.egress == 0 || self.ceiling == 0
    }
}

/// Whether `n` is a root without a memory limit, which no reservation
/// holds (counted in [`Tree::unreserved`]).
fn unreserved(n: &Node) -> bool {
    n.parent == HOST && !n.is_gone() && n.limits.memory == u64::MAX
}

/// The depth of a gone node, which no cell has.
const GONE: u8 = LEVEL;
/// The bits of [`Node::place`] that hold the depth.
const LEVEL: u8 = PROCS - 1;
/// The bit of [`Node::place`] of a cell that may have processes.
const PROCS: u8 = 1 << 5;
/// The bit of [`Node::place`] of a process.
const CREW: u8 = 1 << 6;
/// The bit of [`Node::place`] of a cell promoted when its parent ends.
const PROMOTES: u8 = 1 << 7;
/// Nodes moved at once rather than leaving a gone node: as cheap (1 KiB)
/// and the tree stays without gaps where few cells follow.
const NEAR: usize = 16;
const _: () = assert!(DEPTH_MAX < GONE);

/// [`Node::place`] of a cell at `depth`, which is within its bound, with
/// `policy`.
fn place(depth: u8, policy: OnParentEnd) -> u8 {
    assert!(depth <= DEPTH_MAX, "a depth past its bound");
    match policy {
        OnParentEnd::Cascade => depth,
        OnParentEnd::Promote => depth | PROMOTES,
    }
}

/// Trees are equal when they hold the same cells, wherever their gone
/// nodes are and whatever their cells asked for.
impl PartialEq for Tree {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
            && self.domains == other.domains
            && self.default == other.default
            && self.extras == other.extras
    }
}

impl Eq for Tree {}

impl Default for Tree {
    fn default() -> Self {
        Self::new()
    }
}

/// Fresh domain identifiers: never 0, never one a live domain has.
pub type Fresh<'a> = &'a mut dyn FnMut() -> u32;
/// What a cell uses itself, as limits (descendants: 0).
pub type Usage<'a> = &'a dyn Fn(u32) -> Limits;
/// Asked before each step of a change that allocates, with the most bytes
/// it takes: whether they are there for it. What was held for the step
/// before is let go of then.
pub type Room<'a> = &'a mut dyn FnMut(usize) -> bool;

/// The most the narrowed policies of one cell take of an allocator that
/// serves pages: a policy, a rule list for its egress and one for its
/// ceiling, and the two they are made in, each on a page of its own.
const NARROWED: usize = 5 << 12;
const _: () = assert!(RULES_MAX * size_of::<Rule>() + 16 <= 1 << 12);
const _: () = assert!(size_of::<Policy>() + 16 <= 1 << 12);

/// What `hold` gives for `bytes`, or [`Error::NoMemory`].
fn ask(hold: Room, bytes: usize) -> Result<(), Error> {
    match hold(bytes) {
        true => Ok(()),
        false => Err(Error::NoMemory),
    }
}

/// The whole of a domain's CPU time ([`Tree::part`]): parts are rounded up,
/// an error far below what the least weight takes.
const WHOLE: u128 = 1 << 64;

impl Tree {
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            domains: Vec::new(),
            families: Vec::new(),
            gone: 0,
            default: Arc::new(Policy::DEFAULT),
            extras: Vec::new(),
            nets: 0,
            unseen: Unseen::default(),
            unreserved: 0,
            room: u32::MAX,
            policed: Policed::default(),
            tops: 0,
            leads: false,
            lags: Vec::new(),
            left: HOST,
        }
    }

    /// The domain that cells left for another since this was asked last, by a
    /// move or a promotion: one at most, if it is asked after each change.
    pub fn take_left(&mut self) -> Option<u32> {
        if self.left == HOST {
            return None;
        }
        Some(core::mem::replace(&mut self.left, HOST))
    }

    /// Roots without a memory limit: the cells no reservation holds.
    pub fn unreserved(&self) -> u32 {
        self.unreserved
    }

    /// Takes at most `room` roots without a memory limit from now on: the
    /// kernel's table of cells less what reserved roots hold. A new one,
    /// or copies of one, past it are refused ([`Error::NoMemory`]).
    pub fn set_room(&mut self, room: u32) {
        self.room = room;
    }

    /// Whether `count` more roots without a memory limit fit the room.
    fn room_for_roots(&self, count: u32) -> Result<(), Error> {
        match self.unreserved.checked_add(count) {
            Some(n) if n <= self.room => Ok(()),
            _ => Err(Error::NoMemory),
        }
    }

    /// Number of cells in the tree.
    pub fn len(&self) -> usize {
        self.nodes.len() - self.gone
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn index(&self, id: u32) -> Option<usize> {
        let i = self.nodes.binary_search_by_key(&id, |n| n.id).ok()?;
        (!self.nodes[i].is_gone()).then_some(i)
    }

    /// Leaves a gone node in place of the cell at `i`, which keeps its
    /// identifier for the order and holds nothing; returns the cell's.
    fn bury(&mut self, i: usize) -> Node {
        let gone = Node {
            id: self.nodes[i].id,
            parent: HOST,
            first_child: HOST,
            next_sibling: HOST,
            domain: 0,
            pid: 0,
            cpu_max: u32::MAX,
            children: 0,
            place: GONE,
            flags: 0,
            limits: Limits::ZERO,
            policy: self.default.clone(),
        };
        self.gone += 1;
        core::mem::replace(&mut self.nodes[i], gone)
    }

    /// Drops the gone nodes once they outnumber the cells, so each costs
    /// its share of one pass over the tree.
    fn tidy(&mut self) {
        if self.gone > self.len() {
            self.nodes.retain(|n| !n.is_gone());
            self.gone = 0;
        }
    }

    /// Where identifier `id` is in the nodes (`Ok`), or would go; a gone
    /// node of that identifier (a cell that left comes back: never in the
    /// kernel, whose identifiers are fresh) first drops the gone nodes.
    fn find(&mut self, id: u32) -> Result<usize, usize> {
        let at = self.nodes.binary_search_by_key(&id, |n| n.id);
        if !at.is_ok_and(|i| self.nodes[i].is_gone()) {
            return at;
        }
        self.nodes.retain(|n| !n.is_gone());
        self.gone = 0;
        self.nodes.binary_search_by_key(&id, |n| n.id)
    }

    /// Cell `id`'s node.
    pub fn get(&self, id: u32) -> Option<&Node> {
        self.index(id).map(|i| &self.nodes[i])
    }

    /// Whether cell `id` may have processes.
    #[inline]
    pub fn has_procs(&self, id: u32) -> bool {
        self.leads && self.get(id).is_some_and(Node::procs)
    }

    fn node(&self, id: u32) -> &Node {
        &self.nodes[self.index(id).expect("a cell of the tree")]
    }

    fn node_mut(&mut self, id: u32) -> &mut Node {
        let i = self.index(id).expect("a cell of the tree");
        &mut self.nodes[i]
    }

    /// The root of cell `id`'s domain.
    pub fn root_of(&self, mut id: u32) -> Option<u32> {
        loop {
            let parent = self.get(id)?.parent;
            if parent == HOST {
                return Some(id);
            }
            id = parent;
        }
    }

    /// Every domain with a cell, by identifier, and how many cells it has.
    pub fn domains(&self) -> impl Iterator<Item = (u32, usize)> + Clone {
        self.domains.iter().map(|d| (d.id, d.members as usize))
    }

    /// How many cells domain `id` has.
    pub fn members(&self, id: u32) -> usize {
        let at = self.domain_at(id);
        at.map_or(0, |at| self.domains[at].members as usize)
    }

    /// Every node, by identifier.
    pub fn iter(&self) -> impl Iterator<Item = &Node> + Clone {
        self.nodes.iter().filter(|n| !n.is_gone())
    }

    /// The cell after `at` in the subtree of `top`, which goes from `top`
    /// over all of it, each parent before its children.
    pub fn after(&self, top: u32, mut at: u32) -> Option<u32> {
        let mut next = self.get(at)?.first_child;
        while next == HOST && at != top {
            let n = self.get(at)?;
            (next, at) = (n.next_sibling, n.parent);
        }
        (next != HOST).then_some(next)
    }

    /// The module children numbered above `id`, in the order of their
    /// numbers; of the subtree of cell `top` only, if given.
    pub fn modules_after(&self, id: u32, top: Option<u32>) -> impl Iterator<Item = u32> + '_ {
        let first = self.nodes.partition_point(|n| n.id <= id);
        let after = self.nodes[first..].iter().filter(|n| !n.is_gone());
        after
            .filter(move |n| n.is_module() && top.is_none_or(|t| self.is_ancestor(t, n.id)))
            .map(|n| n.id)
    }

    /// The children of cell `id`, newest first ([`HOST`]: the roots).
    pub fn children(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let host = (id == HOST).then(|| self.iter().filter(|n| n.is_root()).map(|n| n.id));
        let mut next = if id == HOST {
            HOST
        } else {
            self.get(id).map_or(HOST, |n| n.first_child)
        };
        let cells = core::iter::from_fn(move || {
            (next != HOST).then(|| {
                let id = next;
                next = self.node(id).next_sibling;
                id
            })
        });
        host.into_iter().flatten().chain(cells)
    }

    /// Whether `a` is a strict ancestor of `b`.
    pub fn is_ancestor(&self, a: u32, b: u32) -> bool {
        let mut at = b;
        while let Some(n) = self.get(at) {
            if n.parent == a && a != HOST {
                return true;
            }
            at = n.parent;
        }
        false
    }

    /// Whether `by` may act on cell `target`: the host always, a cell only
    /// on its descendants, never on itself or an ancestor (design D2).
    pub fn controls(&self, by: Actor, target: u32) -> bool {
        self.get(target).is_some()
            && match by {
                Actor::Host => true,
                Actor::Cell(a) => self.is_ancestor(a, target),
            }
    }

    /// The subtree of cell `id`, itself first, parents before children.
    pub fn subtree(&self, id: u32) -> Result<Vec<u32>, Error> {
        if self.get(id).is_none() {
            return Err(Error::NotFound);
        }
        let mut out = Vec::new();
        reserve(&mut out, 1)?;
        out.push(id);
        let mut i = 0;
        while i < out.len() {
            let at = out[i];
            for c in self.children(at) {
                if out.len() == out.capacity() {
                    let more = out.len();
                    reserve(&mut out, more)?;
                }
                out.push(c);
            }
            i += 1;
        }
        Ok(out)
    }

    /// How many levels the subtree of `id` has below it.
    fn height(&self, sub: &[u32]) -> u8 {
        let depth = |c: u32| self.standing(self.node(c)).depth;
        let top = depth(sub[0]);
        let below = sub[1..].iter().map(|&c| depth(c) - top);
        below.max().unwrap_or(0)
    }

    /// What a creator would give a cell to make it as cell `id`: its
    /// limits, its policy for when its parent ends and its policies (a
    /// snapshot keeps them, and a refused move puts them back).
    pub fn spec(&self, id: u32) -> Option<Spec> {
        let n = self.get(id)?;
        let p = &n.policy;
        Some(Spec {
            limits: n.limits,
            on_parent_end: n.on_parent_end(),
            procs: n.procs(),
            egress: p.egress.clone(),
            ceiling: Some(p.ceiling.clone()),
            label: p.label.clone(),
            weight: p.weight,
            cpu_max: self.standing(n).cpu_max,
            cpus: p.cpus,
            modules: p.modules.clone(),
            modules_spent: if n.moduled() { self.spent(id) } else { 0 },
        })
    }

    /// The module budget of `n` in force, as limits: its policy's, less the
    /// CPU time spent (design D2 of `spend-module-cpu-time`).
    fn budget_of(&self, n: &Node) -> Limits {
        let budget = n.modules().budget().as_limits();
        budget.left(cpu(self.spent(n.id)))
    }

    /// The module budget of cell `id` in force, for the operator to see.
    pub fn module_budget(&self, id: u32) -> Option<modules::Budget> {
        let n = self.get(id).filter(|n| n.moduled())?;
        Some(modules::Budget::of_limits(self.budget_of(n)))
    }

    /// What cell `id` reserved from its limits: its module budget whole,
    /// and the sum of its other children's charges.
    fn reserved_by(&self, id: u32) -> Limits {
        self.reserved_with_modules(id).0
    }

    /// [`reserved_by`](Self::reserved_by), and the memory of the module
    /// budget its module children took, both in one walk of its children.
    #[inline]
    fn reserved_with_modules(&self, id: u32) -> (Limits, u64) {
        // One look for the cell and one for each child: the tree holds
        // thousands of cells, and every move and quota sync sums this.
        let n = self.node(id);
        let mut sum = match n.moduled() {
            true => self.budget_of(n),
            false => Limits::ZERO,
        };
        let mut modules = 0u64;
        let mut at = n.first_child;
        while at != HOST {
            let c = self.node(at);
            match c.is_module() {
                true => modules = modules.saturating_add(c.limits.charge().memory),
                false => sum = sum.add(c.limits.charge()),
            }
            at = c.next_sibling;
        }
        (sum, modules)
    }

    /// What cell `id`'s module children took: the sum of their charges, and
    /// the memory channels of those that ended hold.
    fn modules_used(&self, id: u32) -> Limits {
        let rooms = Limits {
            memory: self.module_rooms(id),
            ..Limits::ZERO
        };
        self.children(id)
            .map(|c| self.node(c))
            .filter(|c| c.is_module())
            .fold(rooms, |sum, c| sum.add(c.limits.charge()))
    }

    /// What is left of cell `id`'s module budget.
    fn modules_free(&self, id: u32) -> Limits {
        self.budget_of(self.node(id)).left(self.modules_used(id))
    }

    /// Whether cell `id` is a module child or below one: its reservation
    /// comes from a module budget, so it never leaves it by promotion,
    /// which would take its charge out of limits that hold that budget
    /// whole.
    pub fn in_module(&self, mut id: u32) -> bool {
        while let Some(n) = self.get(id) {
            if n.is_module() {
                return true;
            }
            id = n.parent;
        }
        false
    }

    /// What is left of cell `id`'s module budget (design D3 of
    /// `add-cell-modules`): its children count module children alive
    /// and the descendants their limits allow.
    pub fn modules_left(&self, id: u32) -> Option<modules::Budget> {
        self.get(id)
            .map(|_| modules::Budget::of_limits(self.modules_free(id)))
    }

    /// What the reserved roots, those with a memory limit, hold together
    /// (design D4, roots and admission), for the kernel to admit them
    /// against its memory, sockets and cell table: the sum of their memory
    /// and socket limits, and of their charges in descendants (one each
    /// with its descendant limit). A socket or descendant limit left
    /// unlimited counts nothing: such a root shares those with the
    /// unlimited roots (and so has no children). CPU time is not admitted.
    pub fn reserved_roots(&self) -> Limits {
        self.iter()
            .filter(|n| n.parent == HOST)
            .fold(Limits::ZERO, |sum, n| sum.add(n.limits.reservation()))
    }

    /// What cell `id`'s children reserved from its limits.
    pub fn reserved(&self, id: u32) -> Option<Limits> {
        self.get(id).map(|_| self.reserved_by(id))
    }

    /// What cell `id` itself may use: its limits less its children's
    /// reservations.
    pub fn own(&self, id: u32) -> Option<Limits> {
        self.get(id).map(|n| n.limits.left(self.reserved_by(id)))
    }

    /// [`own`](Self::own), and the memory of its module budget that its
    /// living modules leave, which the kernel sets aside for the modules to
    /// come (spec `cell-hierarchy`, reserved roots) and for the channels of
    /// those that ended ([`module_rooms`](Self::module_rooms)).
    pub fn own_with_modules(&self, id: u32) -> Option<(Limits, u64)> {
        self.get(id).map(|n| {
            let (reserved, modules) = self.reserved_with_modules(id);
            let budget = match n.moduled() {
                true => n.modules().budget().memory,
                false => 0,
            };
            (n.limits.left(reserved), budget.saturating_sub(modules))
        })
    }

    /// The free budget of cell `id`, which uses `used` itself (design D4):
    /// its limits less what it uses and what its children reserved.
    pub fn free_budget(&self, id: u32, used: Limits) -> Option<Limits> {
        self.get(id).map(|_| self.free(id, used))
    }

    /// Whether a snapshot of `bytes` may wait for `parent`, which uses `used`
    /// itself, beside those `waiting`, each the parent it waits for and its
    /// bytes (design D1 of `bound-waiting-loads`): they fit the parent's
    /// free budget, and those in the subtree of the parent and of each of
    /// its ancestors fit that cell's own limits. One pass, with a walk up
    /// for each.
    pub fn may_wait(
        &self,
        parent: u32,
        used: Limits,
        bytes: u64,
        waiting: impl Iterator<Item = (u32, u64)>,
    ) -> Result<(), Waits> {
        let p = self.get(parent).ok_or(Waits::Refused(Error::NotFound))?;
        if !p.limits.bounded() {
            return Err(Waits::Refused(Error::Unlimited));
        }
        let domain = self.standing(p).domain;
        // The parent and its ancestors, with what waits below each and not
        // below the one before.
        let mut chain = [(HOST, 0u32, 0u64); DEPTH_MAX as usize];
        let mut at = parent;
        for c in &mut chain {
            c.0 = at;
            at = self.get(at).map_or(HOST, |n| n.parent);
        }
        let (mut cells, mut held) = (0u32, 0u64);
        let mut last = (HOST, None);
        for (to, size) in waiting {
            if to == parent {
                (cells, held) = (cells + 1, held.saturating_add(size));
            }
            if last.0 != to {
                // Nothing in another domain is below the parent's root.
                let near = self.domain(to) == Some(domain);
                let mut at = if near { to } else { HOST };
                last = (to, None);
                while at != HOST && last.1.is_none() {
                    last.1 = chain.iter().position(|c| c.0 == at);
                    at = self.get(at).map_or(HOST, |n| n.parent);
                }
            }
            if let Some(k) = last.1 {
                chain[k].1 += 1;
                chain[k].2 = chain[k].2.saturating_add(size);
            }
        }
        let fits = |cell, own, room: Limits, cells, held: u64| {
            if room.cells != u32::MAX && cells >= room.cells {
                return Err(Waits::Cells {
                    cell,
                    own,
                    room: room.cells,
                    waiting: cells,
                });
            }
            if room.memory != u64::MAX && held.saturating_add(bytes) > room.memory {
                return Err(Waits::Memory {
                    cell,
                    own,
                    room: room.memory,
                    waiting: held,
                });
            }
            Ok(())
        };
        let mut free = self.free(parent, used);
        free.cells = free
            .cells
            .min(u32::from(CHILDREN_MAX.saturating_sub(p.children)));
        fits(parent, true, free, cells, held)?;
        (cells, held) = (0, 0);
        for &(cell, more, size) in chain.iter().take_while(|c| c.0 != HOST) {
            (cells, held) = (cells + more, held.saturating_add(size));
            fits(cell, false, self.node(cell).limits, cells, held)?;
        }
        Ok(())
    }

    fn free(&self, id: u32, used: Limits) -> Limits {
        self.node(id).limits.left(self.reserved_by(id)).left(used)
    }

    /// Adds root `id` of a new domain, whose identifier is `id` (the
    /// kernel's identifiers are fresh: never one a domain had), and returns
    /// its number: 1, or 2 when `skip` is 1 (`skip` is the source's number
    /// for a copy, so a copy's `getpid` differs, design D22; 0 for none).
    pub fn add_root(&mut self, id: u32, spec: Spec, skip: u32) -> Result<u32, Error> {
        if id == HOST || self.domain_at(id).is_ok() {
            return Err(Error::Invalid);
        }
        let mut node = self.made(id, HOST, id, spec)?;
        let free = u32::from(unreserved(&node));
        self.room_for_roots(free)?;
        let i = self.insert_at(id)?;
        reserve(&mut self.domains, 1)?;
        let (pid, next_pid) = first_numbers(skip);
        node.pid = pid;
        self.policed.tally(&node.policy, true);
        self.leads |= node.procs();
        self.nodes.insert(i, node);
        self.touch(id);
        self.unreserved += free;
        self.open(id, next_pid, 1, id);
        Ok(pid)
    }

    /// Where domain `id` is in the domains (`Ok`), or would go.
    fn domain_at(&self, id: u32) -> Result<usize, usize> {
        self.domains.binary_search_by_key(&id, |d| d.id)
    }

    /// Opens domain `id` of family `family` with `members` cells, numbering
    /// from `next_pid` (room reserved).
    fn open(&mut self, id: u32, next_pid: u32, members: u32, family: u32) {
        if let Err(at) = self.domain_at(id) {
            self.domains.insert(
                at,
                Domain {
                    id,
                    next_pid,
                    members,
                    family,
                },
            );
        }
    }

    /// A cell joins domain `id`.
    fn join(&mut self, id: u32) {
        let at = self.domain_at(id).expect("an open domain");
        self.domains[at].members += 1;
    }

    /// A cell leaves domain `id`, which closes with its last.
    fn leave(&mut self, id: u32) {
        self.leave_many(id, 1);
    }

    /// `count` cells leave domain `id`, which closes with its last.
    fn leave_many(&mut self, id: u32, count: u32) {
        let at = self.domain_at(id).expect("an open domain");
        self.domains[at].members -= count;
        if self.domains[at].members == 0 {
            let closed = self.domains.remove(at);
            self.family_left(closed.family);
        }
    }

    /// The outermost top of a walk at or above `id`, sealed, closing or
    /// pending, if any (design D1 of `tree-in-parts`): at most
    /// [`DEPTH_MAX`] looks, and none while no walk is open.
    #[inline]
    pub fn closing_top(&self, id: u32) -> Option<u32> {
        match self.tops {
            0 => None,
            _ => self.climb(id),
        }
    }

    /// Whether a walk is open anywhere.
    #[inline]
    pub fn is_walked(&self) -> bool {
        self.tops != 0
    }

    /// [`closing_top`](Self::closing_top) while a walk is open: out of the
    /// way of the paths that run without one.
    #[cold]
    #[inline(never)]
    fn climb(&self, id: u32) -> Option<u32> {
        let (mut top, mut at) = (None, id);
        while let Some(n) = self.get(at) {
            if n.is_sealed() {
                top = Some(at);
            }
            at = n.parent;
        }
        top
    }

    /// [`Error::Closing`] if `id` is in the subtree of a walk's top.
    #[inline(always)]
    fn unsealed(&self, id: u32) -> Result<(), Error> {
        match self.tops {
            0 => Ok(()),
            _ => self.unsealed_climb(id),
        }
    }

    #[cold]
    #[inline(never)]
    fn unsealed_climb(&self, id: u32) -> Result<(), Error> {
        match self.climb(id) {
            Some(_) => Err(Error::Closing),
            None => Ok(()),
        }
    }

    /// Sets or clears `bit` of the walk on cell `id`, counting the tops.
    fn set_top(&mut self, id: u32, bit: u8, on: bool) -> Result<(), Error> {
        let n = self
            .index(id)
            .map(|i| &mut self.nodes[i])
            .ok_or(Error::NotFound)?;
        let was = n.is_sealed();
        n.set(bit, on);
        let now = n.is_sealed();
        self.tops = self.tops + u32::from(now) - u32::from(was);
        Ok(())
    }

    /// Seals cell `id`, the top of a walk (design D1 of `tree-in-parts`):
    /// from now on its subtree, itself included, takes no child, module
    /// or copy, nothing moves into it or out of it, and its limits, egress
    /// and CPU sets do not change ([`Error::Closing`]); a cell that ends in
    /// it leaves a dead node.
    pub fn seal(&mut self, id: u32) -> Result<(), Error> {
        self.set_top(id, SEALED, true)
    }

    /// Marks sealed cell `id` closing: its walk has counted and reserved,
    /// and the cells of its subtree stop (design D3). `Invalid` unless it
    /// is sealed.
    pub fn mark(&mut self, id: u32) -> Result<(), Error> {
        if self.get(id).ok_or(Error::NotFound)?.flags & SEALED == 0 {
            return Err(Error::Invalid);
        }
        self.set_top(id, CLOSING, true)
    }

    /// Unmarks closing cell `id`, still sealed: its cells may run again,
    /// and its walk puts them back.
    pub fn unmark(&mut self, id: u32) -> Result<(), Error> {
        self.set_top(id, CLOSING, false)
    }

    /// Sets `pending` on cell `id`: a kill or an end waits there for memory
    /// for its walk, and seals what it refuses (design D5).
    pub fn pend(&mut self, id: u32) -> Result<(), Error> {
        self.set_top(id, PENDING, true)
    }

    /// Clears the seal, the mark and `pending` of cell `id`: its walk
    /// ended or gave up.
    pub fn clear(&mut self, id: u32) -> Result<(), Error> {
        if self.get(id).ok_or(Error::NotFound)?.flags & LAG != 0 {
            return Err(Error::Closing); // its walk has cells to apply
        }
        self.set_top(id, TOP, false)
    }

    /// Adds cell `id` as a child of `parent`, at `by`'s request: its limits
    /// are carved from the parent's free budget (the parent uses
    /// `usage(parent)` itself), its egress and ceiling must be within the
    /// parent's and its CPU cap at most the parent's.
    pub fn add_child(
        &mut self,
        id: u32,
        parent: u32,
        spec: Spec,
        by: Actor,
        usage: Usage,
    ) -> Result<(), Error> {
        self.add_child_unlike(id, parent, spec, by, usage, 0)
    }

    /// Adds cell `id` as a module child of `parent`, at `by`'s request
    /// (design D1 of `add-cell-modules`): as [`add_child`](Self::add_child),
    /// but its limits are carved from what is left of the parent's module
    /// budget, its module policy is within the parent's, and a cell may not
    /// move it elsewhere.
    pub fn add_module(&mut self, id: u32, parent: u32, spec: Spec, by: Actor) -> Result<(), Error> {
        self.insert_child(
            id,
            parent,
            spec,
            by,
            &|_| Limits::ZERO,
            Number::Unlike(0),
            true,
        )
    }

    /// [`add_child`](Self::add_child), never numbering the cell `skip` in
    /// the parent's domain: a copy placed there keeps a number unlike its
    /// source's (design D22; 0 for none).
    pub fn add_child_unlike(
        &mut self,
        id: u32,
        parent: u32,
        spec: Spec,
        by: Actor,
        usage: Usage,
        skip: u32,
    ) -> Result<(), Error> {
        self.insert_child(id, parent, spec, by, usage, Number::Unlike(skip), false)
    }

    /// Adds cell `id`, which just left its place under `parent`, there
    /// again for the host, with the number `pid` it had: as
    /// [`add_child`](Self::add_child), but not refused for want of a number.
    pub fn add_child_back(
        &mut self,
        id: u32,
        parent: u32,
        spec: Spec,
        usage: Usage,
        pid: u32,
    ) -> Result<(), Error> {
        let number = Number::Again(pid);
        self.insert_child(id, parent, spec, Actor::Host, usage, number, false)
    }

    /// The CPU cap of a child of `parent` that asks for `cpu_max`: its
    /// parent's if it names none (`u32::MAX`).
    pub fn cap_below(&self, parent: u32, cpu_max: u32) -> u32 {
        match self.get(parent) {
            Some(p) if cpu_max == u32::MAX => self.standing(p).cpu_max,
            _ => cpu_max,
        }
    }

    /// [`add_child_unlike`](Self::add_child_unlike), as a module child or
    /// not.
    #[allow(clippy::too_many_arguments, reason = "the callers above name them")]
    fn insert_child(
        &mut self,
        id: u32,
        parent: u32,
        spec: Spec,
        by: Actor,
        usage: Usage,
        number: Number,
        module: bool,
    ) -> Result<(), Error> {
        let p = self.get(parent).ok_or(Error::NotFound)?;
        self.unsealed(parent)?;
        if by != Actor::Host && by != Actor::Cell(parent) && !self.controls(by, parent) {
            return Err(Error::Denied);
        }
        if spec.cpus != 0 {
            return Err(Error::Invalid); // exclusive sets go to roots
        }
        let cpu_max = self.cap_below(parent, spec.cpu_max);
        let ceiling = spec.ceiling.as_ref().unwrap_or(&spec.egress);
        if !spec.egress.within(p.egress())
            || !ceiling.within(p.ceiling())
            || cpu_max > p.cpu_max
            || (spec.procs && !self.may_give_procs(by))
            || (spec.on_parent_end == OnParentEnd::Promote && (module || self.in_module(parent)))
        {
            return Err(Error::Denied);
        }
        // Room first: a policy whose budget is past what is left is refused
        // for its budget, one naming what the parent's lacks for that
        // (design D3a of `add-cell-modules`).
        // A process has room for no child: only a refusal looks what it is.
        let room = self.room_for(parent, module, spec.limits.charge(), 1, usage);
        room.map_err(|e| self.whole(parent).err().unwrap_or(e))?;
        if !spec.modules.is_empty() && !spec.modules.within(p.modules()) {
            return Err(Error::Denied);
        }
        if p.level() >= DEPTH_MAX {
            return Err(Error::TooDeep);
        }
        let domain = p.domain;
        // Whoever asks, it opens of the floor what its parent does (design
        // D3 of `floor-openings-per-cell`).
        let ceiling = spec.ceiling.unwrap_or_else(|| spec.egress.clone());
        let spec = Spec {
            egress: spec.egress.opened_by(p.egress())?,
            ceiling: Some(ceiling),
            cpu_max,
            ..spec
        };
        let mut node = self.made(id, parent, domain, spec)?;
        node.set(MODULE, module);
        let i = self.insert_at(id)?;
        if module {
            reserve(&mut self.extras, 1)?;
        }
        node.pid = match number {
            Number::Unlike(skip) => self.enroll(domain, skip, 1)?,
            Number::Again(pid) => {
                self.join(domain);
                pid
            }
        };
        self.policed.tally(&node.policy, true);
        self.leads |= node.procs();
        node.next_sibling = self.first_of(parent, id);
        self.nodes.insert(i, node);
        self.touch(id);
        if module {
            self.start_spending(parent);
        }
        Ok(())
    }

    /// Whether `parent` can take `count` more children charging `charge`
    /// each, from its module budget if `module`.
    fn room_for(
        &self,
        parent: u32,
        module: bool,
        charge: Limits,
        count: u32,
        usage: Usage,
    ) -> Result<(), Error> {
        let p = self.node(parent);
        if !p.limits.bounded() {
            return Err(Error::Unlimited);
        }
        if u32::from(p.children) + count > u32::from(CHILDREN_MAX) {
            return Err(Error::TooManyChildren);
        }
        let mut all = Limits::ZERO;
        for _ in 0..count {
            all = all.add(charge);
        }
        let room = match module {
            true => self.modules_free(parent),
            false => self.free(parent, usage(parent)),
        };
        if !all.fits(room) {
            return Err(Error::Budget);
        }
        Ok(())
    }

    /// A new node for `spec`, checked, not yet in the tree.
    /// (Its caller's [`insert_at`](Self::insert_at) refuses an identifier
    /// in the tree, before anything changes.)
    fn made(&self, id: u32, parent: u32, domain: u32, spec: Spec) -> Result<Node, Error> {
        if !(WEIGHT_MIN..=WEIGHT_MAX).contains(&spec.weight) {
            return Err(Error::Invalid);
        }
        if spec.procs && !spec.limits.bounded() {
            return Err(Error::Unlimited);
        }
        let modules = spec.modules.less(spec.modules_spent)?;
        if !modules.is_empty() {
            let budget = modules.budget();
            if budget != modules::Budget::ZERO && !spec.limits.bounded() {
                return Err(Error::Unlimited);
            }
            if !budget.as_limits().fits(spec.limits) {
                return Err(Error::Budget);
            }
        }
        let ceiling = spec.ceiling.unwrap_or_else(|| spec.egress.clone());
        let ceiling = ceiling.unopened()?;
        let policy = Policy {
            egress: spec.egress,
            ceiling,
            label: spec.label,
            weight: spec.weight,
            cpus: spec.cpus,
            modules,
        };
        let depth = if parent == HOST {
            1
        } else {
            self.node(parent).level() + 1
        };
        Ok(Node {
            id,
            parent,
            first_child: HOST,
            next_sibling: HOST,
            domain,
            pid: 0,
            cpu_max: spec.cpu_max,
            children: 0,
            place: place(depth, spec.on_parent_end) | (u8::from(spec.procs) * PROCS),
            flags: if policy.modules.is_empty() {
                0
            } else {
                MODULED
            },
            limits: spec.limits,
            policy: self.shared(policy)?,
        })
    }

    /// `policy`, shared with the default when it is the default.
    fn shared(&self, policy: Policy) -> Result<Arc<Policy>, Error> {
        if policy == *self.default {
            return Ok(self.default.clone());
        }
        alloc_point()?;
        Ok(Arc::new(policy))
    }

    /// Policies `p` with egress `egress` and ceiling `ceiling`, under a
    /// parent, so without an exclusive CPU set (a root's alone, design D17:
    /// a cell moved into another domain runs on its CPUs): the same record
    /// when they do not change.
    fn narrowed(
        &self,
        p: &Arc<Policy>,
        egress: Egress,
        ceiling: Egress,
    ) -> Result<Arc<Policy>, Error> {
        if p.egress == egress && p.ceiling == ceiling && p.cpus == 0 {
            return Ok(p.clone());
        }
        self.shared(Policy {
            egress,
            ceiling,
            cpus: 0,
            ..Policy::clone(p)
        })
    }

    /// Policies `p` below a cell with `egress` and `ceiling`: as they are if
    /// within these, or else their intersection, made within what `hold`
    /// gives.
    fn narrowed_by(
        &self,
        p: &Arc<Policy>,
        egress: &Egress,
        ceiling: &Egress,
        hold: Room,
    ) -> Result<Arc<Policy>, Error> {
        if stays(p, egress, ceiling) {
            return Ok(p.clone());
        }
        ask(hold, NARROWED)?;
        let egress = p.egress.intersect(egress)?;
        let ceiling = p.ceiling.intersect(ceiling)?;
        self.narrowed(p, egress, ceiling)
    }

    /// The policies of `cells`, in their order, below a cell with `egress`
    /// and `ceiling`: made once for the cells that share one, which
    /// share the new one (design D2 of `share-narrowed-policies`). None if
    /// all stay as they are. Room for one more is left.
    fn narrowed_all(
        &self,
        cells: &[u32],
        egress: &Egress,
        ceiling: &Egress,
        hold: Room,
    ) -> Result<Vec<Arc<Policy>>, Error> {
        let stay = |&c: &u32| stays(&self.node(c).policy, egress, ceiling);
        let cells = if cells.iter().all(stay) { &[] } else { cells };
        let mut out = Vec::new();
        ask(hold, (cells.len() + 1) * size_of::<Arc<Policy>>())?;
        reserve(&mut out, cells.len() + 1)?;
        if cells.len() < 2 {
            for &c in cells {
                out.push(self.narrowed_by(&self.node(c).policy, egress, ceiling, hold)?);
            }
            return Ok(out);
        }
        // The cells by the policy they have: those that share one together.
        let mut by_policy = Vec::new();
        ask(hold, cells.len() * size_of::<(*const Policy, usize)>())?;
        reserve(&mut by_policy, cells.len())?;
        for (k, &c) in cells.iter().enumerate() {
            let policy = &self.node(c).policy;
            by_policy.push((Arc::as_ptr(policy), k));
            out.push(policy.clone());
        }
        by_policy.sort_unstable();
        for same in by_policy.chunk_by(|a, b| a.0 == b.0) {
            let policy = &self.node(cells[same[0].1]).policy;
            let policy = self.narrowed_by(policy, egress, ceiling, hold)?;
            same.iter().for_each(|&(_, k)| out[k] = policy.clone());
        }
        Ok(out)
    }

    /// Where `id` goes in the nodes, with room for it.
    fn insert_at(&mut self, id: u32) -> Result<usize, Error> {
        let at = self.find(id).err().ok_or(Error::Exists)?;
        reserve(&mut self.nodes, 1)?;
        Ok(at)
    }

    /// Links node `id` under `parent` (a cell) and counts its reservation.
    fn link(&mut self, id: u32, parent: u32) {
        let first = self.first_of(parent, id);
        let n = self.node_mut(id);
        n.parent = parent;
        n.next_sibling = first;
    }

    /// Makes `id` the first of `parent`'s children, one more now, and returns
    /// which was: `id`'s next sibling.
    fn first_of(&mut self, parent: u32, id: u32) -> u32 {
        let p = self.node_mut(parent);
        p.children += 1;
        core::mem::replace(&mut p.first_child, id)
    }

    /// Unlinks node `id` from its parent's children (a root: nothing).
    fn unlink(&mut self, id: u32) {
        let (parent, next) = {
            let n = self.node(id);
            (n.parent, n.next_sibling)
        };
        if parent == HOST {
            return;
        }
        if self.node(parent).first_child == id {
            self.node_mut(parent).first_child = next;
        } else {
            let mut at = self.node(parent).first_child;
            while self.node(at).next_sibling != id {
                at = self.node(at).next_sibling;
            }
            self.node_mut(at).next_sibling = next;
        }
        self.node_mut(parent).children -= 1;
        let n = self.node_mut(id);
        n.parent = HOST;
        n.next_sibling = HOST;
        n.set(MODULE, false);
    }

    /// `count` cells join domain `domain` and take its next numbers, the
    /// first never `skip`: one look in the domains. Returns the first, or
    /// [`Error::NoNumber`], with nothing changed, if it has not that many
    /// left.
    fn enroll(&mut self, domain: u32, skip: u32, count: u32) -> Result<u32, Error> {
        let at = self.domain_at(domain).expect("an open domain");
        let first = self.next_numbers(at, skip, count)?;
        self.domains[at].members += count;
        Ok(first)
    }

    /// The next `count` numbers in the domain at `at`, as
    /// [`enroll`](Self::enroll) gives them.
    fn next_numbers(&mut self, at: usize, skip: u32, count: u32) -> Result<u32, Error> {
        let d = &mut self.domains[at];
        let first = d.next_pid + u32::from(d.next_pid == skip);
        // `first` is one past the end at most, when the last was skipped.
        if (NUMBERS_END + 1 - first) <= count {
            return Err(Error::NoNumber);
        }
        d.next_pid = first + count;
        Ok(first)
    }

    /// How many numbers domain `id` still has to give; 0 if it is none.
    pub fn numbers_left(&self, id: u32) -> u32 {
        let at = self.domain_at(id);
        at.map_or(0, |at| NUMBERS_END - self.domains[at].next_pid)
    }

    /// Makes `next` the next number of domain `id`, for tests.
    pub fn set_next_number(&mut self, id: u32, next: u32) {
        let at = self.domain_at(id).expect("an open domain");
        self.domains[at].next_pid = next;
    }

    /// Adds the cells `ids` as copies of `source` (design D13): siblings of
    /// it in its domain (a copy holds what its source held: the same
    /// tenant), all or none, numbered there after every cell it had, so
    /// never with the source's number. Copies of a root are roots; copies
    /// of any other cell are carved from its parent's budget again.
    /// A copy has the source's limits and policies, and no children; a copy
    /// of a module child is one too, carved from its parent's module
    /// budget.
    /// `placed(k, pid, domain)` learns the number and domain of copy `k`.
    pub fn add_copies(
        &mut self,
        source: u32,
        ids: &[u32],
        usage: Usage,
        placed: &mut dyn FnMut(usize, u32, u32),
    ) -> Result<(), Error> {
        let si = self.index(source).ok_or(Error::NotFound)?;
        self.unsealed(source)?;
        let s = &self.nodes[si];
        let (parent, pid, domain) = (s.parent, s.pid, s.domain);
        let count = u32::try_from(ids.len()).map_err(|_| Error::Invalid)?;
        // Copies of a root without a memory limit are such roots too.
        let free = if unreserved(s) { count } else { 0 };
        if parent != HOST {
            if s.mode() == Mode::Crew {
                return Err(Error::Process);
            }
            self.room_for(parent, s.is_module(), s.limits.charge(), count, usage)?;
            if !self.net_copies(source, count) {
                return Err(Error::Budget);
            }
        } else if free > 0 {
            self.room_for_roots(free)?;
        }
        // Where a single copy goes, found once.
        let (mut place, len) = (None, self.nodes.len());
        for (k, &id) in ids.iter().enumerate() {
            let at = self.find(id);
            if id == HOST || ids[..k].contains(&id) || at.is_ok() {
                return Err(Error::Exists);
            }
            place = at.err().filter(|_| ids.len() == 1);
        }
        // Gone nodes dropped on the way moved the source.
        let si = match self.nodes.len() == len {
            true => si,
            false => self.index(source).expect("the source"),
        };
        reserve(&mut self.nodes, ids.len())?;
        self.extras_room(ids.len())?;
        // An exclusive CPU set stays with one domain, and the CPU time its
        // modules spent does not come back.
        let set = self.nodes[si].policy.cpus != 0;
        let spent = match self.nodes[si].moduled() {
            true => self.spent(source),
            false => 0,
        };
        let policy = match set || spent != 0 {
            true => Some(self.shared(Policy {
                cpus: 0,
                modules: self.nodes[si].modules().less(spent)?,
                ..Policy::clone(&self.nodes[si].policy)
            })?),
            false => None,
        };
        let first = self.enroll(domain, pid, count)?;
        // Nothing fails from here. Each copy is made in its place.
        self.unreserved += free;
        let mut si = si;
        for (k, &id) in ids.iter().enumerate() {
            let i = place.unwrap_or_else(|| {
                let at = self.nodes.binary_search_by_key(&id, |n| n.id);
                at.unwrap_err()
            });
            let node = self.nodes[si].clone();
            self.nodes.insert(i, node);
            si += usize::from(i <= si);
            let n = &mut self.nodes[i];
            (n.id, n.first_child, n.next_sibling, n.children) = (id, HOST, HOST, 0);
            if let Some(p) = &policy {
                n.policy = p.clone();
                n.set(MODULED, !p.modules.is_empty());
            }
            self.policed.tally(&self.nodes[i].policy, true);
            let p = first + k as u32;
            self.nodes[i].pid = p;
            if parent != HOST {
                self.link(id, parent);
            }
            self.copy_extra(source, id);
            placed(k, p, domain);
        }
        Ok(())
    }

    /// Gives cell `old` the identifier `new` (a resume gives the cell a new
    /// kernel identifier); its place and domain stay. A resume is a copy
    /// (design D22): the cell takes a new number in its domain, never its
    /// old one, unless its domain has none left: then it keeps the one it
    /// had, which no other cell got meanwhile. Returns its number
    /// and domain, or `None` if `old` was not in the tree or `new` was, or
    /// while a walk is open at it or above it (design D1 of
    /// `tree-in-parts`): the walk counted the cells there.
    pub fn rekey(&mut self, old: u32, new: u32) -> Option<(NonZeroU32, u32)> {
        if new == HOST || self.unsealed(old).is_err() {
            return None;
        }
        let mut at = self.find(new).err()?;
        let i = self.index(old)?;
        if at.abs_diff(i) > NEAR && reserve(&mut self.nodes, 1).is_ok() {
            // The node in its new place (the end, for a fresh identifier),
            // a gone one in the old.
            let mut node = self.bury(i);
            node.id = new;
            self.nodes.insert(at, node);
        } else {
            // Near, or no room: moves the node in one rotation.
            if at > i {
                self.nodes[i..at].rotate_left(1);
                at -= 1;
            } else {
                self.nodes[at..=i].rotate_right(1);
            }
            self.nodes[at].id = new;
        }
        let (parent, first) = (self.nodes[at].parent, self.nodes[at].first_child);
        if parent != HOST {
            let p = self.node_mut(parent);
            if p.first_child == old {
                p.first_child = new;
            } else {
                let mut at = p.first_child;
                while self.node(at).next_sibling != old {
                    at = self.node(at).next_sibling;
                }
                self.node_mut(at).next_sibling = new;
            }
        }
        let mut c = first;
        while c != HOST {
            let n = self.node_mut(c);
            n.parent = new;
            c = n.next_sibling;
        }
        let domain = self.nodes[at].domain;
        let d = self.domain_at(domain);
        if let Ok(pid) = self.next_numbers(d.expect("an open domain"), 0, 1) {
            self.nodes[at].pid = pid;
        }
        // Never 0, so that the pair comes back in registers.
        let pid = NonZeroU32::new(self.nodes[at].pid);
        self.rekey_extra(old, new);
        if self.gone > self.len() {
            self.tidy();
        }
        pid.map(|pid| (pid, domain))
    }

    /// Moves cell `id` under `to` ([`HOST`]: makes it a root), at `by`'s
    /// request (design D2). Refused unless `by` controls the cell (and, for
    /// a cell parent, is that parent or controls it), the new parent is
    /// outside the cell's subtree and, unless `by` is the host, in the same
    /// domain; the depth, the parent's children and its free budget must
    /// hold the subtree. The subtree's egress and ceiling become their
    /// intersection with the new parent's. A cell made a root at a cell's
    /// request takes its reservation out of every ancestor's limits for
    /// good, so promotion creates nothing, and keeps the earliest deadline
    /// of its ancestors at `now` (design D2 of `bound-promotion`); at the
    /// host's request the old parent gets the reservation back. A subtree
    /// that changes domain is numbered again in it, its top cell first. Only the host moves a module child,
    /// which then is one no more; the cell's module policy must be within
    /// its new parent's (design D3 of `add-cell-modules`).
    pub fn reparent(
        &mut self,
        id: u32,
        to: u32,
        by: Actor,
        usage: Usage,
        now: u64,
        fresh: Fresh,
    ) -> Result<(), Error> {
        let change = self.plan_reparent(id, to, by, usage, now, fresh, &mut |_| true)?;
        self.make(change);
        Ok(())
    }

    /// [`reparent`](Self::reparent) checked whole, not yet made: the
    /// tree's contents are as they were (only its room for the move
    /// grew). The policies that change are made within what `hold` gives:
    /// refused (`NoMemory`), nothing has changed.
    #[allow(clippy::too_many_arguments, reason = "one request, and its room")]
    pub fn plan_reparent(
        &mut self,
        id: u32,
        to: u32,
        by: Actor,
        usage: Usage,
        now: u64,
        fresh: Fresh,
        hold: Room,
    ) -> Result<Change, Error> {
        if to == HOST {
            reserve(&mut self.domains, 1)?; // room for its new domain
            self.family_room()?; // and the count it will share
            reserve(&mut self.extras, 1)?; // and its budget, deadline and lender
        }
        let n = self.whole(id)?;
        self.unsealed(id)?;
        if self.tops != 0 && self.walks_below(id) {
            return Err(Error::Closing); // it comes after that walk (D5)
        }
        if to != HOST {
            self.unsealed(to)?;
        }
        if !self.controls(by, id)
            || (n.is_module() && by != Actor::Host)
            || (to == HOST && by != Actor::Host && self.in_module(id))
        {
            return Err(Error::Denied);
        }
        if to != HOST {
            let t = self.whole(to)?;
            if n.moduled() && !n.modules().within(t.modules()) {
                return Err(Error::Denied);
            }
            if let Actor::Cell(a) = by
                && a != to
                && !self.is_ancestor(a, to)
            {
                return Err(Error::Denied);
            }
            if to == id || self.is_ancestor(id, to) {
                return Err(Error::Cycle);
            }
            if t.domain != n.domain && by != Actor::Host {
                return Err(Error::Denied);
            }
        }
        if n.parent == to {
            return Ok(Change::none(id));
        }
        // Out of a cap or an exclusive set, it would run beside it (design
        // D3 and D4 of `bound-promotion`).
        if to == HOST && by != Actor::Host && self.cpu_holder(n.parent).is_some() {
            return Err(Error::Denied);
        }
        let sub = self.subtree(id)?;
        let depth = if to == HOST {
            1
        } else {
            self.node(to).level() + 1
        };
        if depth + self.height(&sub) > DEPTH_MAX {
            return Err(Error::TooDeep);
        }
        // Promoted at a cell's request, it takes its part of its root's
        // weight (design D5 of `bound-promotion`).
        let mut split = None;
        if to == HOST && by != Actor::Host {
            let root = self.root_of(id).expect("a cell's root");
            let w = self.weight_part(id);
            if w == 0 {
                return Err(Error::Budget);
            }
            ask(hold, NARROWED)?;
            let rest = self.node(root).weight() - w;
            split = Some((root, self.weighing(id, w)?, self.weighing(root, rest)?));
        }
        // What its subtree used is paid for where it used it: it moves with
        // what is left.
        let mut used = Vec::new();
        if sub.iter().any(|&c| usage(c).cpu_ns != 0) {
            ask(hold, sub.len() * size_of::<u64>())?;
            reserve(&mut used, sub.len())?;
            used.extend(sub.iter().map(|&c| usage(c).cpu_ns));
        }
        let charge = n.limits.left(cpu(self.leaves(&sub, usage))).charge();
        // Egress, ceiling and caps of the subtree under its new parent.
        let cap = self.get(to).map_or(u32::MAX, |p| p.cpu_max);
        let mut narrowed = Vec::new();
        if to != HOST {
            let room = self.free(to, usage(to));
            let p = self.node(to);
            if !p.limits.bounded() {
                return Err(Error::Unlimited);
            }
            if p.children >= CHILDREN_MAX {
                return Err(Error::TooManyChildren);
            }
            if !charge.fits(room) || !self.net_moves(id, to) {
                return Err(Error::Budget);
            }
            // Below a module child, every cell cascades.
            let promotes = |&c: &u32| self.node(c).on_parent_end() == OnParentEnd::Promote;
            if self.in_module(to) && sub.iter().any(promotes) {
                return Err(Error::Denied);
            }
            let top = p.policy.clone();
            narrowed = self.narrowed_all(&sub, &top.egress, &top.ceiling, hold)?;
        }
        let domain = if to == HOST {
            Some(fresh())
        } else if self.node(to).domain != n.domain {
            Some(self.node(to).domain)
        } else {
            None
        };
        // Each cell takes a number in the domain it moves to.
        if to != HOST && domain.is_some_and(|d| self.numbers_left(d) < sub.len() as u32) {
            return Err(Error::NoNumber);
        }
        let places = places(&sub, &narrowed, hold)?;
        Ok(Change {
            top: id,
            sub,
            used,
            policies: narrowed,
            places,
            moved: Some(Move {
                to,
                by,
                now,
                depth,
                cap,
                domain,
                split,
            }),
            cpus: None,
        })
    }

    /// Gives `change`, a move of a cell to the host's, the exclusive CPU
    /// set `set` for the root it makes, as [`set_cpus`](Self::set_cpus)
    /// would once made: `Invalid` unless the cell is a root then,
    /// `NoMemory` unless `hold` gives the room for its policy.
    pub fn plan_cpus(&self, change: &mut Change, set: u64, hold: Room) -> Result<(), Error> {
        let n = self.get(change.top).ok_or(Error::NotFound)?;
        self.unsealed(change.top)?;
        let root = change.moved.as_ref().map_or(n.is_root(), |m| m.to == HOST);
        if !root {
            return Err(Error::Invalid); // exclusive sets go to roots
        }
        if n.policy.cpus != set {
            ask(hold, NARROWED)?;
            change.cpus = Some(self.shared(Policy {
                cpus: set,
                ..Policy::clone(&n.policy)
            })?);
        }
        Ok(())
    }

    /// The cells `change` gives another egress policy, in ascending order:
    /// taken from it before it is made, their networks follow it.
    pub fn repoliced(&self, change: &mut Change) -> Vec<u32> {
        let mut cells = core::mem::take(&mut change.places);
        cells.retain(|&(c, k)| {
            let (old, new) = (&self.node(c).policy, &change.policies[k as usize]);
            !Arc::ptr_eq(old, new) && old.egress != new.egress
        });
        cells.into_iter().map(|(c, _)| c).collect()
    }

    /// Makes `change`, planned on this tree as it is: nothing fails and
    /// nothing is allocated. Returns the cells whose ancestors or policies
    /// changed ([`Change::cells`]).
    pub fn make(&mut self, change: Change) -> Vec<u32> {
        let Change {
            top,
            sub,
            used,
            policies,
            moved,
            cpus,
            ..
        } = change;
        self.spend_used(&sub, used);
        if let Some(Move {
            to,
            by,
            now,
            depth,
            cap,
            domain,
            split,
        }) = moved
        {
            let n = self.node(top);
            let (old, charge, was) = (n.parent, n.limits.charge(), unreserved(n));
            let kept = to == HOST && old != HOST && matches!(by, Actor::Cell(_));
            if kept {
                self.release(old, HOST, charge);
                self.net_promote(top, HOST, self.taken(top));
                self.keep_deadline(top, HOST, now);
            }
            if let Some((root, policy, rest)) = split {
                self.node_mut(top).policy = policy;
                self.node_mut(root).policy = rest;
                self.lend(top, root);
            } else {
                self.lend(top, HOST); // the host moved it: owed to nobody
            }
            // What it kept, the owners above lost: nothing goes back.
            let takes = match kept {
                true => NetBudget::ZERO,
                false => self.uncarve(top),
            };
            self.unlink(top);
            self.touch(top);
            let shift = i16::from(depth) - i16::from(self.node(top).level());
            for &c in &sub {
                let c = self.node_mut(c);
                c.set_level((i16::from(c.level()) + shift) as u8);
                c.cpu_max = c.cpu_max.min(cap);
            }
            if to != HOST {
                self.link(top, to);
                self.carve_for(top, takes);
            }
            let now = unreserved(self.node(top));
            self.unreserved = self.unreserved + u32::from(now) - u32::from(was);
            if let Some(domain) = domain {
                self.renumber(&sub, domain, to == HOST);
            }
        }
        for (&c, policy) in sub.iter().zip(policies) {
            let mut policed = self.policed;
            policed.tally(&self.node(c).policy, false);
            policed.tally(&policy, true);
            self.policed = policed;
            self.node_mut(c).policy = policy;
        }
        if let Some(policy) = cpus {
            self.node_mut(top).policy = policy;
        }
        sub
    }

    /// What cell `id`'s subtree takes of its living root's weight when it
    /// is promoted: its [`part`](Self::part) of it, rounded down.
    fn weight_part(&self, id: u32) -> u16 {
        let root = self.root_of(id).expect("a cell's root");
        let part = self.part(id, &mut None);
        (u128::from(self.node(root).weight()) * part / WHOLE) as u16
    }

    /// The part of its domain's CPU time cell `id`'s subtree has, of
    /// [`WHOLE`]: each cell's is shared by it and its children by weight (as
    /// `rhizo_sched::fair::Fair` does). `last` keeps the parent looked at
    /// last, with its part and the weight it shares, for the next of its
    /// children.
    fn part(&self, id: u32, last: &mut Option<(u32, u128, u128)>) -> u128 {
        let weight = |id: u32| u128::from(self.node(id).weight());
        let shared = |id: u32| weight(id) + self.children(id).map(weight).sum::<u128>();
        let parent = self.node(id).parent;
        let (_, part, sum) = match *last {
            Some(l) if l.0 == parent => l,
            _ => {
                // The path from the root down to the parent.
                let mut path = [HOST; DEPTH_MAX as usize];
                let (mut at, mut depth) = (parent, 0);
                while at != HOST {
                    path[depth] = at;
                    (at, depth) = (self.node(at).parent, depth + 1);
                }
                let mut part = WHOLE;
                for pair in path[..depth].windows(2).rev() {
                    part = (part * weight(pair[0])).div_ceil(shared(pair[1]));
                }
                *last.insert((parent, part, shared(parent)))
            }
        };
        (part * weight(id)).div_ceil(sum)
    }

    /// Cell `id`'s policies with weight `weight`.
    fn weighing(&self, id: u32, weight: u16) -> Result<Arc<Policy>, Error> {
        self.shared(Policy {
            weight,
            ..Policy::clone(&self.node(id).policy)
        })
    }

    /// Root `id` ends: the weight it still has and gives nobody, `left`,
    /// goes back to the root it was taken from, if it lives and is one, and
    /// what was taken from `id` is owed to that one from now on (design D5
    /// of `bound-promotion`). Without memory for it the weight is lost: it
    /// never grows.
    fn give_back(&mut self, id: u32, left: u16) {
        if self.extras.is_empty() {
            return; // nothing was promoted
        }
        let lender = self.owe_to_lender(id);
        if let Some(l) = self.get(lender)
            && l.is_root()
            && let Ok(p) = self.weighing(lender, l.weight().saturating_add(left).min(WEIGHT_MAX))
        {
            self.node_mut(lender).policy = p;
        }
    }

    /// The nearest of `at` and its ancestors with a CPU cap or an exclusive
    /// CPU set, which its subtree does not leave by promotion.
    pub fn cpu_holder(&self, mut at: u32) -> Option<u32> {
        while at != HOST {
            let n = self.node(at);
            if self.standing(n).cpu_max != u32::MAX || n.cpus() != 0 {
                return Some(at);
            }
            at = n.parent;
        }
        None
    }

    /// Takes `charge` out of the limits of `from` and every ancestor of it
    /// below `to` for good (a promotion, design D2), keeping each one's
    /// free budget.
    fn release(&mut self, from: u32, to: u32, charge: Limits) {
        let mut at = from;
        while at != to {
            let n = self.node_mut(at);
            n.limits = n.limits.left(charge);
            at = n.parent;
        }
    }

    /// `ns` of CPU time, used by a child of cell `id` that ended (a module
    /// child with `module`) and by those below it, are spent (design D1 of
    /// `spend-module-cpu-time`): they leave the limits of `id` and of its
    /// ancestors for good, and the module budgets on the way, each one's
    /// free budget as it was with the child alive. At most what is left of
    /// what the child's limit came from, the module budget or what `id` may
    /// still use itself: a child can end a time slice past its limit.
    pub fn spend(&mut self, id: u32, module: bool, ns: u64) {
        if ns == 0 || self.get(id).is_none() {
            return;
        }
        let left = match module {
            true => self.modules_free(id),
            false => self.free(id, Limits::ZERO),
        };
        let spent = ns.min(left.cpu_ns);
        let (mut at, mut module) = (id, module);
        while at != HOST && spent != 0 {
            if module {
                self.spend_modules(at, spent);
            }
            let n = self.node_mut(at);
            n.limits = n.limits.left(cpu(spent));
            (at, module) = (n.parent, n.is_module());
        }
    }

    /// What cells below cell `id`, each having used `usage`, used past their
    /// limits: its module children's time, then its other children's.
    fn past(&self, id: u32, usage: Usage) -> (u64, u64) {
        let (mut modules, mut others) = (0u64, 0u64);
        for c in self.children(id) {
            let past = usage(c).cpu_ns;
            let past = past.saturating_sub(self.free(c, Limits::ZERO).cpu_ns);
            let sum = match self.node(c).is_module() {
                true => &mut modules,
                false => &mut others,
            };
            *sum = sum.saturating_add(past);
        }
        (modules, others)
    }

    /// How much CPU time leaves the limit of the top of the subtree `sub`,
    /// each cell of it having used `usage`, once
    /// [`spend_used`](Self::spend_used) spends that.
    fn leaves(&self, sub: &[u32], usage: Usage) -> u64 {
        sub.iter().fold(0, |sum: u64, &c| {
            let own = self.free(c, Limits::ZERO).cpu_ns;
            let used = usage(c).cpu_ns.min(own);
            let (modules, others) = self.past(c, usage);
            sum.saturating_add(used)
                .saturating_add(others.min(own - used))
                .saturating_add(modules.min(self.modules_free(c).cpu_ns))
        })
    }

    /// Spends the CPU time `used` that each cell of the subtree `sub` used
    /// (design D7 of `spend-module-cpu-time`): from what the cell may use
    /// itself, and what is past that as at the cell's end.
    fn spend_used(&mut self, sub: &[u32], mut used: Vec<u64>) {
        for (&c, used) in sub.iter().zip(&mut used) {
            let own = self.free(c, Limits::ZERO).cpu_ns;
            self.spend(c, false, *used);
            *used = used.saturating_sub(own);
        }
        // Siblings come together in `sub`: each parent pays once.
        let (mut parent, mut past) = (HOST, [0u64; 2]);
        for (&c, used) in sub.iter().zip(used) {
            let n = self.node(c);
            let (of, module) = (n.parent, n.is_module());
            if of != parent {
                self.spend(parent, false, past[0]);
                self.spend(parent, true, past[1]);
                (parent, past) = (of, [0; 2]);
            }
            let past = &mut past[usize::from(module)];
            *past = past.saturating_add(used);
        }
        self.spend(parent, false, past[0]);
        self.spend(parent, true, past[1]);
    }

    /// Puts the cells `sub` (a subtree, its top first) in domain `domain`
    /// and numbers them again there; with `fresh`, the domain is new, its
    /// top is its root and it shares the count of the one they leave (room
    /// reserved).
    fn renumber(&mut self, sub: &[u32], domain: u32, fresh: bool) {
        self.left = self.node(sub[0]).domain;
        if fresh {
            let family = self.family_of(self.node(sub[0]).domain);
            self.family_joined(family);
            self.open(domain, 1, 0, family);
        }
        for &c in sub {
            let old = core::mem::replace(&mut self.node_mut(c).domain, domain);
            self.leave(old);
            self.join(domain);
        }
        let at = self.domain_at(domain).expect("an open domain");
        let first = self.next_numbers(at, 0, sub.len() as u32);
        let first = first.expect("numbers left, as the move was checked");
        for (pid, &c) in (first..).zip(sub) {
            self.node_mut(c).pid = pid;
        }
    }

    /// The CPU cap each of the cells `kept` gets when the cells `gone` above
    /// them end (design D3 of `bound-promotion`): the smaller of its own
    /// and its even part of every cap that ends above it; and
    /// [`Ended::owed`].
    #[allow(clippy::type_complexity, reason = "the two lists of `Ended`")]
    fn caps_left(
        &self,
        gone: &[u32],
        kept: &[u32],
    ) -> Result<(Vec<u32>, Vec<(u32, u32, u32)>), Error> {
        let (mut caps, mut owed) = (Vec::new(), Vec::new());
        reserve(&mut caps, kept.len())?;
        caps.extend(kept.iter().map(|&p| self.node(p).cpu_max));
        // The capped cells that end and how many are kept below each.
        let mut capped = Vec::new();
        for &g in gone {
            if self.node(g).cpu_max != u32::MAX {
                reserve(&mut capped, 1)?;
                capped.push((g, 0u32));
            }
        }
        if capped.is_empty() {
            return Ok((caps, owed));
        }
        capped.sort_unstable();
        let find = |capped: &[(u32, u32)], g: u32| capped.binary_search_by_key(&g, |c| c.0).ok();
        let end = self.node(gone[0]).parent;
        for &p in kept {
            let mut at = self.node(p).parent;
            while at != end {
                if let Some(i) = find(&capped, at) {
                    capped[i].1 += 1;
                }
                at = self.node(at).parent;
            }
        }
        for (cap, &p) in caps.iter_mut().zip(kept) {
            let mut at = self.node(p).parent;
            while at != end {
                if let Some(i) = find(&capped, at) {
                    *cap = (*cap).min(self.node(at).cpu_max / capped[i].1);
                    reserve(&mut owed, 1)?;
                    owed.push((at, p, capped[i].1));
                }
                at = self.node(at).parent;
            }
        }
        Ok((caps, owed))
    }

    /// Ends cell `id` (design D3): each child whose policy is `Promote`
    /// goes under the nearest living ancestor with a CPU cap or an
    /// exclusive CPU set (design D3 and D4 of `bound-promotion`), or ends
    /// if it has no room there or no part of an ended cap; with no such
    /// ancestor it becomes a root (its reservation leaving the surviving
    /// ancestors' limits and their deadlines kept, as a promotion at a
    /// cell's request at `now`), every other descendant ends with it, and the parent
    /// gets the reservation back. CPU time the cells used is spent for the
    /// whole subtree: the kernel takes it out of the parent's limit
    /// ([`spend`](Self::spend); [`Ended::gone`] names whose).
    ///
    /// Under a walk's top (design D1 of `tree-in-parts`) a cell's end only
    /// makes its node dead: it keeps its children and its charges on its
    /// parent, and nothing ends or is promoted. The end of a dead node,
    /// which its walk makes, then does all the above; each child it
    /// promotes is then sealed and marked, the top of the walk that goes on
    /// over it, with the dead nodes it holds (D2). [`Error::Closing`]
    /// while a walk's top is below it: that walk ends first (D5).
    pub fn end(&mut self, id: u32, now: u64, fresh: Fresh) -> Result<Ended, Error> {
        match self.tops {
            0 => self.remove::<false>(id, now, fresh),
            _ => self.end_in_walk(id, now, fresh),
        }
    }

    /// [`end`](Self::end) while a walk is open.
    #[cold]
    #[inline(never)]
    fn end_in_walk(&mut self, id: u32, now: u64, fresh: Fresh) -> Result<Ended, Error> {
        let i = self.index(id).ok_or(Error::NotFound)?;
        let n = &self.nodes[i];
        let top = n.is_sealed();
        if n.flags & LAG != 0 {
            return Err(Error::Closing); // a promoted top its walk applies
        }
        if !n.is_dead() && self.climb(id).is_some() {
            // Under a walk's top (design D1 of `tree-in-parts`): the node
            // stays, with its charges and its children, for the walk.
            self.nodes[i].set(DEAD, true);
            return Ok(Ended::default());
        }
        if self.in_lag(id) {
            // Its promotion's walk is not done (D2).
            return Err(Error::Closing);
        }
        let ended = self.remove::<true>(id, now, fresh)?;
        if top {
            self.tops -= 1; // a dead top, which its walk removes
        }
        Ok(ended)
    }

    /// [`end`](Self::end) of a cell under no walk's top, or of a dead node;
    /// `WALK` while a walk is open.
    #[inline(always)]
    fn remove<const WALK: bool>(
        &mut self,
        id: u32,
        now: u64,
        fresh: Fresh,
    ) -> Result<Ended, Error> {
        let n = self.get(id).ok_or(Error::NotFound)?;
        if n.children == 0 {
            let domain = n.domain;
            let mut policed = self.policed;
            policed.tally(&n.policy, false);
            let given = n.is_root().then(|| n.weight());
            self.unreserved -= u32::from(unreserved(n));
            self.policed = policed;
            if !self.extras.is_empty() {
                if let Some(weight) = given {
                    self.give_back(id, weight);
                }
                self.uncarve(id);
                self.drop_extras(&[id]);
            }
            self.unlink(id);
            self.touch(id);
            self.leave(domain);
            let i = self.index(id).expect("a cell of the tree");
            if self.nodes.len() - i > NEAR {
                self.bury(i);
                self.tidy();
            } else {
                self.nodes.remove(i);
            }
            return Ok(Ended::default());
        }
        // Who ends and who is promoted, before anything changes.
        let mut ended = Ended::default();
        reserve(&mut ended.gone, 1)?;
        ended.gone.push(id);
        let mut i = 0;
        while i < ended.gone.len() {
            let at = ended.gone[i];
            for c in self.children(at) {
                let list = match self.node(c).on_parent_end() {
                    OnParentEnd::Cascade => &mut ended.gone,
                    OnParentEnd::Promote => &mut ended.promoted,
                };
                reserve(list, 1)?;
                list.push(c);
            }
            i += 1;
        }
        // Each promoted subtree.
        let mut subs = Vec::new();
        reserve(&mut subs, ended.promoted.len())?;
        for &p in &ended.promoted {
            subs.push(self.subtree(p)?);
        }
        // A walk open below waits for its own end (design D5 of
        // `tree-in-parts`): only it removes or moves its top. Dead nodes
        // below are of cells that died under a walk above (D1); in a
        // subtree promoted here they go with it, still dead.
        let mut below = ended.gone[1..].iter().chain(subs.iter().flatten());
        if WALK && below.any(|&c| self.node(c).flags & TOP != 0) {
            return Err(Error::Closing);
        }
        let walked = WALK && self.node(id).is_dead();
        // Where they go, and what they get of the caps that end.
        let parent = self.node(id).parent;
        let to = self.cpu_holder(parent).unwrap_or(HOST);
        let (mut caps, owed) = self.caps_left(&ended.gone, &ended.promoted)?;
        ended.owed = owed;
        // As roots, they take their parts of their root's weight: of the
        // domain's CPU time, or once the root itself ends and uses none, of
        // what those kept had of it.
        let root = self.root_of(id).expect("a cell's root");
        let left = self.node(root).weight();
        let mut parts = Vec::new();
        reserve(&mut parts, ended.promoted.len())?;
        let mut last = None;
        parts.extend(
            ended
                .promoted
                .iter()
                .zip(&caps)
                .map(|(&p, &cap)| match (to, cap) {
                    (HOST, 1..) => self.part(p, &mut last),
                    _ => 0,
                }),
        );
        let whole = match root == id {
            true => parts.iter().sum::<u128>().max(1),
            false => WHOLE,
        };
        let mut weights = Vec::new();
        reserve(&mut weights, ended.promoted.len())?;
        // A hair more, so that what the parts were rounded up by takes no
        // unit from another; all the hairs together are far below one.
        let hair = whole >> 32;
        weights.extend(
            ended
                .promoted
                .iter()
                .zip(&parts)
                .map(|(&p, &part)| match to {
                    HOST => ((u128::from(left) * part + hair) / whole) as u16,
                    _ => self.node(p).weight(),
                }),
        );
        let mut room = match to {
            HOST => usize::MAX,
            _ => usize::from(CHILDREN_MAX - self.node(to).children) + usize::from(to == parent),
        };
        // Those that fit move to the front, in one pass: an ending cell
        // can leave tens of thousands that do not.
        let mut fit = 0;
        for k in 0..ended.promoted.len() {
            let why = match (caps[k], weights[k], room) {
                (0, ..) => "no part left of a CPU cap",
                (_, 0, _) => "no part left of a CPU weight",
                (.., 0) => "no room under its capped ancestor",
                _ => {
                    ended.promoted.swap(fit, k);
                    subs.swap(fit, k);
                    caps.swap(fit, k);
                    weights.swap(fit, k);
                    (fit, room) = (fit + 1, room - 1);
                    continue;
                }
            };
            reserve(&mut ended.unfit, 1)?;
            reserve(&mut ended.gone, subs[k].len())?;
            ended.unfit.push((ended.promoted[k], why));
            ended.gone.extend_from_slice(&subs[k]);
        }
        ended.promoted.truncate(fit);
        if fit > 0 {
            reserve(&mut ended.refused, fit)?;
        }
        subs.truncate(fit);
        caps.truncate(fit);
        weights.truncate(fit);
        let mut narrowed = Vec::new();
        for (&p, &weight) in ended.promoted.iter().zip(&weights) {
            if self.node(p).weight() != weight {
                reserve(&mut narrowed, 1)?;
                narrowed.push((p, self.weighing(p, weight)?));
            }
        }
        self.extras_room(ended.promoted.len())?;
        // Whom the weight of new roots is taken from: the root above them,
        // or once it ends too, the one it owed its own.
        let mut lender = HOST;
        let mut domains = Vec::new();
        if to == HOST && !ended.promoted.is_empty() {
            let left = left - weights.iter().sum::<u16>();
            lender = match root == id {
                true => self.lender(id),
                false => {
                    reserve(&mut narrowed, 1)?;
                    narrowed.push((root, self.weighing(root, left)?));
                    root
                }
            };
            if lender != HOST {
                reserve(&mut self.extras, ended.promoted.len())?;
            }
            reserve(&mut self.domains, ended.promoted.len())?;
            self.family_room()?;
            reserve(&mut domains, ended.promoted.len())?;
            domains.extend(ended.promoted.iter().map(|_| fresh()));
        }
        // Nothing fails from here.
        for (c, policy) in narrowed {
            self.node_mut(c).policy = policy;
        }
        // Ended, a root without a memory limit leaves the table's count;
        // promoted, a cell under a reserved root joins it if it has none.
        self.unreserved -= u32::from(unreserved(self.node(id)));
        for (k, &p) in ended.promoted.iter().enumerate() {
            let charge = self.node(p).limits.charge();
            self.release(parent, to, charge);
            self.net_promote(p, to, self.taken(p));
            self.keep_deadline(p, to, now);
            if to == HOST {
                self.lend(p, lender);
            }
            self.unlink(p);
            self.touch(p);
            let depth = match to {
                HOST => 1,
                _ => self.node(to).level() + 1,
            };
            let shift = self.node(p).level() - depth;
            let sub = &subs[k][..];
            for &c in sub {
                let c = self.node_mut(c);
                c.set_level(c.level() - shift);
                c.cpu_max = c.cpu_max.min(caps[k]);
            }
            match to {
                HOST => {
                    self.renumber(sub, domains[k], true);
                    self.family_born(domains[k]);
                }
                _ => self.link(p, to),
            }
            self.unreserved += u32::from(unreserved(self.node(p)));
            if walked {
                // A walk goes on over it (D2), its cells stopped: it is
                // that walk's top, sealed and marked.
                self.node_mut(p).set(SEALED | CLOSING, true);
                self.tops += 1;
            }
        }
        if root == id {
            self.give_back(id, left - weights.iter().sum::<u16>());
        }
        self.uncarve(id);
        self.unlink(id);
        for k in 0..ended.gone.len() {
            self.touch(ended.gone[k]);
            let domain = self.node(ended.gone[k]).domain;
            self.leave(domain);
        }
        for k in 0..ended.gone.len() {
            let n = self.index(ended.gone[k]).expect("a cell of the tree");
            let mut policed = self.policed;
            policed.tally(&self.nodes[n].policy, false);
            self.policed = policed;
        }
        ended.gone.sort_unstable_by(|a, b| b.cmp(a));
        let gone = |c: u32| ended.gone.binary_search_by(|g| c.cmp(g));
        self.nodes.retain(|n| gone(n.id).is_err());
        let own = gone(id).expect("the cell itself");
        self.drop_extras(&ended.gone);
        ended.gone.remove(own);
        Ok(ended)
    }

    /// Sets cell `id`'s limits at `by`'s request: the host sets a root's
    /// freely; any other change must fit the parent's free budget (as if
    /// the cell's old limits were given back), or what is left of its
    /// module budget for a module child, and no change may leave the cell
    /// less than its module budget, its children's reservations and what
    /// it uses.
    pub fn set_limits(
        &mut self,
        id: u32,
        limits: Limits,
        by: Actor,
        usage: Usage,
    ) -> Result<(), Error> {
        let n = self.whole(id)?;
        self.unsealed(id)?;
        if !self.controls(by, id) {
            return Err(Error::Denied);
        }
        // As `set_modules`: no budget without limits to carve it from.
        let budgeted = n.moduled() && n.modules().budget() != modules::Budget::ZERO;
        if (n.children > 0 || budgeted || n.procs()) && !limits.bounded() {
            return Err(Error::Unlimited);
        }
        if !self.reserved_by(id).add(usage(id)).fits(limits) {
            return Err(Error::Budget);
        }
        if n.moduled() && !self.budget_of(n).fits(limits) {
            return Err(Error::Budget);
        }
        let parent = n.parent;
        if parent != HOST {
            let free = match n.is_module() {
                true => self.modules_free(parent),
                false => self.free(parent, usage(parent)),
            };
            let room = free.add(n.limits.charge());
            if !limits.charge().fits(room) {
                return Err(Error::Budget);
            }
        }
        let was = unreserved(n);
        let n = self.node_mut(id);
        n.limits = limits;
        let now = unreserved(n);
        self.unreserved = self.unreserved + u32::from(now) - u32::from(was);
        Ok(())
    }

    /// Sets cell `id`'s egress policy and ceiling at `by`'s request (design
    /// D7): the host sets a root's freely and another cell's within its
    /// parent's; a cell may only narrow its descendants'. The descendants'
    /// become their intersection with the new ones. The host opens the
    /// floor for a root as it says, and for another cell where its parent
    /// has it opened; a cell's narrowing keeps what its descendant had
    /// opened (design D4 of `floor-openings-per-cell`).
    pub fn set_egress(
        &mut self,
        id: u32,
        egress: Egress,
        ceiling: Egress,
        by: Actor,
    ) -> Result<(), Error> {
        let change = self.plan_egress(id, egress, ceiling, by, &mut |_| true)?;
        self.make(change);
        Ok(())
    }

    /// [`set_egress`](Self::set_egress) checked whole, not yet made. The
    /// policies that change are made within what `hold` gives: refused
    /// (`NoMemory`), nothing has changed.
    pub fn plan_egress(
        &self,
        id: u32,
        egress: Egress,
        ceiling: Egress,
        by: Actor,
        hold: Room,
    ) -> Result<Change, Error> {
        let n = self.whole(id)?;
        self.unsealed(id)?;
        if !self.controls(by, id) {
            return Err(Error::Denied);
        }
        let from = match (by, n.parent) {
            (Actor::Host, HOST) => None,
            (Actor::Host, p) => Some(self.node(p)),
            (Actor::Cell(_), _) => Some(n),
        };
        let egress = match from {
            None => egress,
            Some(from)
                if !egress.within(from.egress())
                    || !ceiling.within(from.ceiling())
                    || egress.opens_beyond(from.egress()) =>
            {
                return Err(Error::Denied);
            }
            Some(from) => {
                ask(hold, NARROWED)?;
                egress.opened_by(from.egress())?
            }
        };
        ask(hold, NARROWED)?;
        let ceiling = ceiling.unopened()?;
        let sub = self.subtree(id)?;
        let mut narrowed = self.narrowed_all(&sub[1..], &egress, &ceiling, hold)?;
        ask(hold, NARROWED)?;
        narrowed.push(self.narrowed(&n.policy, egress, ceiling)?);
        narrowed.rotate_right(1); // in the subtree's order, its top first
        let places = places(&sub, &narrowed, hold)?;
        Ok(Change {
            top: id,
            sub,
            used: Vec::new(),
            policies: narrowed,
            places,
            moved: None,
            cpus: None,
        })
    }

    /// Gives root `id` the exclusive CPU set `set` (design D17; 0: none),
    /// which its whole domain runs on: `reparent` to the host's with a set
    /// (control protocol version 5). Whether the set fits the machine and
    /// the other roots' sets is the host's to check.
    pub fn set_cpus(&mut self, id: u32, set: u64) -> Result<(), Error> {
        let n = self.whole(id)?;
        self.unsealed(id)?;
        if !n.is_root() {
            return Err(Error::Invalid); // exclusive sets go to roots
        }
        if n.policy.cpus != set {
            let policy = self.shared(Policy {
                cpus: set,
                ..Policy::clone(&n.policy)
            })?;
            self.node_mut(id).policy = policy;
        }
        Ok(())
    }

    /// Sets what happens to cell `id` when its parent ends, at the request
    /// of an ancestor or the host (design D3).
    pub fn set_on_parent_end(
        &mut self,
        id: u32,
        policy: OnParentEnd,
        by: Actor,
    ) -> Result<(), Error> {
        if !self.controls(by, id) {
            return Err(if self.get(id).is_none() {
                Error::NotFound
            } else {
                Error::Denied
            });
        }
        self.whole(id)?;
        self.unsealed(id)?;
        if policy == OnParentEnd::Promote && self.in_module(id) {
            return Err(Error::Denied);
        }
        self.node_mut(id).set_on_parent_end(policy);
        Ok(())
    }

    /// Sets cell `id`'s module policy (design D3 of `add-cell-modules`),
    /// at the host's request only: within its parent's, holding its
    /// children's, its budget carved from its limits as if its old budget
    /// were given back, and holding what its module children took.
    pub fn set_modules(
        &mut self,
        id: u32,
        policy: modules::Policy,
        by: Actor,
        usage: Usage,
    ) -> Result<(), Error> {
        let n = self.whole(id)?;
        if by != Actor::Host {
            return Err(Error::Denied);
        }
        let parent = self.get(n.parent).map(Node::modules);
        if parent.is_some_and(|p| !policy.within(p))
            || self
                .children(id)
                .any(|c| !self.node(c).modules().within(&policy))
        {
            return Err(Error::Denied);
        }
        if policy.budget() != modules::Budget::ZERO && !n.limits.bounded() {
            return Err(Error::Unlimited);
        }
        let old = self.budget_of(n);
        let free = self.free(id, usage(id)).add(old);
        let budget = policy.budget().as_limits();
        if !budget.fits(free) || !self.modules_used(id).fits(budget) {
            return Err(Error::Budget);
        }
        let moduled = !policy.is_empty();
        let policy = self.shared(Policy {
            modules: policy,
            ..Policy::clone(&n.policy)
        })?;
        let n = self.node_mut(id);
        n.policy = policy;
        n.set(MODULED, moduled);
        self.spent_none(id);
        Ok(())
    }

    /// Checks the tree's invariants (design D19): identifiers in order;
    /// links, depths, domains and counts consistent; numbers unique in
    /// each domain and below its counter; every reservation the sum of
    /// its children's charges and within the limits; children only under
    /// bounded cells; policies and caps within the parent's.
    pub fn check(&self) -> Result<(), &'static str> {
        for w in self.nodes.windows(2) {
            if w[0].id >= w[1].id {
                return Err("identifiers out of order");
            }
        }
        if !self.leads && self.iter().any(Node::procs) {
            return Err("a cell with processes the tree does not know of");
        }
        if self.nodes.iter().filter(|n| n.is_gone()).count() != self.gone {
            return Err("gone nodes miscounted");
        }
        // As read: a cell whose promotion lags (design D2 of
        // `tree-in-parts`) holds its old fields until its walk passes.
        let at = |id| self.standing(self.node(id));
        for n in self.iter() {
            let s = self.standing(n);
            if n.id == HOST || s.domain == 0 || s.pid == Some(0) {
                return Err("identifier, domain or number 0");
            }
            let root = self.root_of(n.id).ok_or("a broken parent chain")?;
            let d = self.domain_at(s.domain).map(|at| self.domains[at]);
            if s.domain != at(root).domain || d.is_err() {
                return Err("a domain unlike its root's, or closed");
            }
            if d.is_ok_and(|d| s.pid.is_some_and(|p| p >= d.next_pid)) {
                return Err("a number not below its domain's counter");
            }
            if s.pid.is_some_and(|p| p >= NUMBERS_END) {
                return Err("a number that is no positive `pid_t`");
            }
            let same = |m: &Node| (at(m.id).domain, at(m.id).pid) == (s.domain, s.pid);
            if s.pid.is_some() && self.iter().any(|m| m.id != n.id && same(m)) {
                return Err("a number twice in a domain");
            }
            let count = self.children(n.id).count();
            let living = self.living_children(n.id);
            if count != usize::from(n.children) || living > usize::from(CHILDREN_MAX) {
                return Err("children miscounted");
            }
            let budget = self.budget_of(n);
            let (mut sum, mut modules) = (budget, Limits::ZERO);
            for c in self.children(n.id) {
                let c = self.get(c).ok_or("a child not in the tree")?;
                let below = self.standing(c);
                if c.parent != n.id || below.depth != s.depth + 1 {
                    return Err("a child's parent or depth is wrong");
                }
                if c.egress().opens_beyond(n.egress()) {
                    return Err("a floor opening its parent lacks");
                }
                if !c.egress().within(n.egress())
                    || !c.ceiling().within(n.ceiling())
                    || below.cpu_max > s.cpu_max
                    || !c.modules().within(n.modules())
                {
                    return Err("a child's policy is wider than its parent's");
                }
                match c.is_module() {
                    true => modules = modules.add(c.limits.charge()),
                    false => sum = sum.add(c.limits.charge()),
                }
            }
            if !sum.fits(n.limits) || !modules.fits(budget) {
                return Err("reserved more than the limits");
            }
            if n.is_module() && n.is_root() {
                return Err("a root module child");
            }
            if n.is_module() && !self.spends(n.parent) {
                return Err("a module child its parent could not pay for");
            }
            if n.moduled() == n.modules().is_empty() {
                return Err("a module policy flagged wrongly");
            }
            if n.on_parent_end() == OnParentEnd::Promote && self.in_module(n.id) {
                return Err("a cell that may leave a module budget");
            }
            let budgeted = n.modules().budget() != modules::Budget::ZERO;
            if (count > 0 || budgeted) && !n.limits.bounded() {
                return Err("children under unbounded limits");
            }
            if s.depth == 0 || s.depth > DEPTH_MAX || (n.is_root() != (s.depth == 1)) {
                return Err("a depth out of bounds");
            }
            if n.parent != HOST {
                let p = self.get(n.parent).ok_or("a parent not in the tree")?;
                if !self.children(p.id).any(|c| c == n.id) {
                    return Err("a cell missing from its parent's children");
                }
            }
        }
        if self.iter().any(|n| n.ceiling().opens_beyond(&Egress::None)) {
            return Err("a ceiling that opens the floor");
        }
        let mut policed = Policed::default();
        for n in self.iter() {
            policed.tally(&n.policy, true);
        }
        if policed != self.policed {
            return Err("policed cells counted other than afresh");
        }
        if self.iter().filter(|n| n.is_sealed()).count() != self.tops as usize {
            return Err("walks' tops miscounted");
        }
        self.check_lags()?;
        self.check_crews()?;
        if self.iter().any(|n| n.is_closing() && n.flags & SEALED == 0) {
            return Err("a closing top not sealed");
        }
        if self
            .iter()
            .any(|n| n.is_dead() && self.closing_top(n.id).is_none())
        {
            return Err("a dead node under no walk's top");
        }
        if self.iter().filter(|n| unreserved(n)).count() != self.unreserved as usize {
            return Err("roots without a memory limit miscounted");
        }
        for d in &self.domains {
            let members = self
                .iter()
                .filter(|n| self.standing(n).domain == d.id)
                .count();
            if d.members == 0 || d.members as usize != members {
                return Err("a domain's cells miscounted");
            }
        }
        self.check_families()?;
        self.check_extras()
    }
}
