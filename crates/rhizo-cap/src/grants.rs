//! Handles as grants (design D8, D9 and D24 of `add-cell-hierarchy`): who
//! holds which kernel object with which rights, who granted it, what it was
//! derived from, and the exposure check every new flow edge passes.
//!
//! Every handle is a [`Grant`]. A grant made from another (an attenuation,
//! a transfer, a copy's inheritance) is its child, so the grants form a
//! derivation forest and revoking one removes its whole subtree. Grant
//! numbers are indices of the table, private to the kernel: a cell only
//! ever sees descriptors and `/run/rhizo` entries the kernel maps to them.
//!
//! Every operation checks and allocates before it changes anything, so a
//! refused or failed one leaves the table as it was (design D19).
//! Revocation, unlinking and the end of a cell never allocate and never
//! fail.

use crate::limits::{CHAIN_MAX, CHANNELS_MAX, DEPTH_MAX, HANDLES_MAX};
use crate::tree::{After, Shape};
use crate::{Actor, Change, Channels, Error, HOST, Label, Tree, put, reserve, take, under};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

mod exposure;
#[cfg(test)]
pub(crate) use exposure::steps;
#[cfg(test)]
pub(crate) mod oracle;

pub use exposure::CHECK_WORK_MAX;

/// What a handle allows on its object (design D9). Each kind of object has
/// its own rights; a grant holds a subset of its kind's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rights(u16);

impl Rights {
    pub const NONE: Self = Self(0);
    /// Cell: its state changes and output.
    pub const OBSERVE: Self = Self(1);
    /// Cell: write its standard input.
    pub const INPUT: Self = Self(1 << 1);
    /// Cell: open a channel to it.
    pub const MESSAGE: Self = Self(1 << 2);
    /// Cell: the operations of design D2 (on a template: make copies).
    pub const CONTROL: Self = Self(1 << 3);
    /// Channel endpoint: send messages to the peer.
    pub const SEND: Self = Self(1 << 4);
    /// Channel endpoint: receive the messages queued on it.
    pub const RECEIVE: Self = Self(1 << 5);
    /// Channel endpoint: move handles with messages (`SCM_RIGHTS`).
    pub const CARRY: Self = Self(1 << 6);
    /// Accelerator: model sessions on the models the handle lists.
    pub const INFER: Self = Self(1 << 7);
    /// Accelerator: compute sessions.
    pub const COMPUTE: Self = Self(1 << 8);
    /// Accelerator: its subtree's use.
    pub const STATS: Self = Self(1 << 9);
    /// View: read the shared files.
    pub const READ: Self = Self(1 << 10);
    /// View: change the shared files.
    pub const WRITE: Self = Self(1 << 11);
    /// Cell: send it signals, `SIGKILL` included, and nothing else (change
    /// `add-signals`, design D1).
    pub const SIGNAL: Self = Self(1 << 12);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    /// The rights both hold.
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
    /// The rights as bits, as a snapshot records them.
    pub const fn bits(self) -> u16 {
        self.0
    }
    /// Rights from bits: any bits, which the caller checks against a
    /// kind's ([`Object::rights`]).
    pub const fn from_bits(bits: u16) -> Self {
        Self(bits)
    }
    /// Whether every right of `other` is here.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    /// Whether any right of `other` is here.
    pub const fn any(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

impl core::ops::BitOr for Rights {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

/// The kernel object a handle names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Object {
    /// A cell (or a template) by its identifier in the tree.
    Cell(u32),
    /// An endpoint of a channel of [`Channels`]: channel `e >> 1`, side
    /// `e & 1`; its peer is `e ^ 1`.
    Endpoint(u32),
    /// An accelerator the host registered ([`Grants::register_accel`]).
    Accel(u32),
    /// A live view (design D11): a volume the kernel numbers, shared by
    /// every holder of a handle on it, its owner included.
    View(u32),
}

impl Object {
    /// Every right a handle on this kind of object may hold.
    pub const fn rights(self) -> Rights {
        match self {
            Object::Cell(_) => Rights::OBSERVE
                .union(Rights::INPUT)
                .union(Rights::MESSAGE)
                .union(Rights::CONTROL)
                .union(Rights::SIGNAL),
            Object::Endpoint(_) => Rights::SEND.union(Rights::RECEIVE).union(Rights::CARRY),
            Object::Accel(_) => Rights::INFER.union(Rights::COMPUTE).union(Rights::STATS),
            Object::View(_) => Rights::READ.union(Rights::WRITE),
        }
    }
}

/// The accelerator budgets of `add-accelerators` D5 (design D24): device
/// memory and KV bytes in host memory in bytes, device time in
/// milliseconds per second, open sessions. Reserved only, like the tree's
/// limits: a derived handle's are carved from its source's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AccelBudget {
    pub mem: u64,
    pub kv_host: u64,
    pub time: u32,
    pub sessions: u32,
}

impl AccelBudget {
    pub const ZERO: Self = Self {
        mem: 0,
        kv_host: 0,
        time: 0,
        sessions: 0,
    };

    /// `self + b`, or `None` past the fields' range.
    fn add(self, b: Self) -> Option<Self> {
        Some(Self {
            mem: self.mem.checked_add(b.mem)?,
            kv_host: self.kv_host.checked_add(b.kv_host)?,
            time: self.time.checked_add(b.time)?,
            sessions: self.sessions.checked_add(b.sessions)?,
        })
    }

    /// `self - b`, or `None` if any field would go negative.
    fn left(self, b: Self) -> Option<Self> {
        Some(Self {
            mem: self.mem.checked_sub(b.mem)?,
            kv_host: self.kv_host.checked_sub(b.kv_host)?,
            time: self.time.checked_sub(b.time)?,
            sessions: self.sessions.checked_sub(b.sessions)?,
        })
    }

    /// Whether every field is at most `room`'s.
    pub fn fits(self, room: Self) -> bool {
        room.left(self).is_some()
    }
}

/// What an accelerator handle allows beyond its rights: the models it may
/// open sessions on, one bit per model the host registered (at most
/// [`MODELS_MAX`](crate::limits::MODELS_MAX)), and its budget. Zero for
/// handles on other objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AccelTerms {
    pub models: u64,
    pub budget: AccelBudget,
}

impl AccelTerms {
    /// Whether these terms allow nothing `wide` does not.
    pub fn within(&self, wide: &AccelTerms) -> bool {
        self.models & !wide.models == 0 && self.budget.fits(wide.budget)
    }
}

/// What one asks a new grant to be: its rights, its holder, the label the
/// granter chose for it in the holder's `/run/rhizo`, and, for an
/// accelerator, its terms.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ask {
    pub rights: Rights,
    pub holder: u32,
    pub label: Label,
    pub accel: AccelTerms,
}

/// No grant.
const NIL: u32 = u32::MAX;
/// Grants revoked together from which the indices are passed over once
/// instead of shifted per grant ([`Grants::remove_tree`]).
const BATCH: usize = 8;

/// One handle: `{object, rights, holder, grantor, parent grant}` (design
/// D9), with its place in the derivation forest. Everything a snapshot
/// records of a handle (kind, rights, label, terms) is plain data here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    object: Object,
    rights: Rights,
    /// Length of its derivation chain: 1 for a grant made from no other.
    depth: u8,
    holder: u32,
    /// Who made it: [`HOST`], or the cell that granted, derived or sent it.
    grantor: u32,
    parent: u32,
    first_child: u32,
    next_sibling: u32,
    label: Label,
    accel: AccelTerms,
}

impl Grant {
    pub fn object(&self) -> Object {
        self.object
    }
    pub fn rights(&self) -> Rights {
        self.rights
    }
    /// The cell that holds it.
    pub fn holder(&self) -> u32 {
        self.holder
    }
    /// The cell that made it, [`HOST`] for the host.
    pub fn grantor(&self) -> u32 {
        self.grantor
    }
    /// The grant it was derived from.
    pub fn parent(&self) -> Option<u32> {
        (self.parent != NIL).then_some(self.parent)
    }
    /// Length of its derivation chain, 1 for a grant made from no other.
    pub fn chain(&self) -> u8 {
        self.depth
    }
    pub fn label(&self) -> &Label {
        &self.label
    }
    /// Its accelerator terms (zero for other objects).
    pub fn accel(&self) -> &AccelTerms {
        &self.accel
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Slot {
    Used(Grant),
    /// A free slot, and the next free one.
    Free(u32),
}

/// What a cell uses of an accelerator handle's budget itself (its own
/// sessions), by grant number.
pub type AccelUse<'a> = &'a dyn Fn(u32) -> AccelBudget;
/// Told each grant that leaves the table, with its number.
pub type Gone<'a> = &'a mut dyn FnMut(u32, &Grant);

/// The grant table of a kernel (design D9), and the accelerators the host
/// registered (D24).
///
/// Three indices find a cell's grants at the cost of their number, not
/// the table's (change `index-grants-per-cell`): grant numbers sorted by
/// holder, by object and by grantor (the host's left out: it never
/// comes back as another). They are derived from the slots, kept by
/// every operation that adds, moves or removes a grant and never
/// recorded: a snapshot records a cell's handles, not the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grants {
    slots: Vec<Slot>,
    /// The first free slot, then each one's next.
    free: u32,
    /// Registered accelerators: identifier, models and capacity.
    accels: Vec<(u32, AccelTerms)>,
    by_holder: Vec<(u32, u32)>,
    by_object: Vec<(Object, u32)>,
    by_grantor: Vec<(u32, u32)>,
    /// For each cell with a handle end in its subtree, sorted by cell: its
    /// parent when it was counted and the grants held in its subtree plus
    /// the grants on a cell of it (design D10 of `park-idle-cells`, P1).
    /// Derived from the grants and the tree, never recorded.
    ends: Ends,
    work: Work,
}

/// The counts of handle ends, sorted by cell, and how many of them are 0:
/// a count that reaches 0 stays until they are half the list, then all go
/// in one pass, so ending many cells is linear (design D10).
#[derive(Debug, Clone, Default)]
struct Ends {
    list: Vec<End>,
    zeros: usize,
}

impl Ends {
    /// The counts that are not 0.
    fn live(&self) -> impl Iterator<Item = &End> {
        self.list.iter().filter(|e| e.count != 0)
    }

    fn find(&self, x: u32) -> Result<usize, usize> {
        self.list.binary_search_by_key(&x, |e| e.cell)
    }

    /// Takes `n` from `x`'s count and its counted ancestors'.
    fn down(&mut self, mut x: u32, n: u32) {
        if n == 0 {
            return;
        }
        while x != HOST {
            let Ok(i) = self.find(x) else {
                return;
            };
            let e = &mut self.list[i];
            e.count -= n;
            x = e.parent;
            if e.count == 0 {
                self.zeros += 1;
            }
        }
        self.tidy();
    }

    /// Drops the counts at 0 once they are half the list.
    fn tidy(&mut self) {
        if self.zeros > self.list.len() / 2 {
            self.list.retain(|e| e.count != 0);
            self.zeros = 0;
        }
    }
}

impl PartialEq for Ends {
    fn eq(&self, other: &Self) -> bool {
        self.live().eq(other.live())
    }
}

impl Eq for Ends {}

/// A cell's count of handle ends in its subtree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct End {
    cell: u32,
    /// Its parent when counted: a count leaves along the parents it was
    /// added along, even when they have left the tree since.
    parent: u32,
    count: u32,
}

/// The work the exposure checks may still do in this hold of the kernel's
/// lock (design D10, P2), and how many holds are open: none, and each
/// check has the whole bound. Not part of the table's state.
#[derive(Debug, Default)]
struct Work {
    left: AtomicU32,
    holds: AtomicU32,
}

impl Clone for Work {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for Work {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Work {}

impl Default for Grants {
    fn default() -> Self {
        Self::new()
    }
}

/// The flow rights of a cell handle, from the holder to the cell and back
/// (design D8). A signal is a flow to the cell (design D1 of
/// `add-signals`).
const TO_CELL: Rights = Rights::INPUT.union(Rights::CONTROL).union(Rights::SIGNAL);
const FROM_CELL: Rights = Rights::OBSERVE.union(Rights::CONTROL);

impl Grants {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: NIL,
            accels: Vec::new(),
            by_holder: Vec::new(),
            by_object: Vec::new(),
            by_grantor: Vec::new(),
            ends: Ends::default(),
            work: Work::default(),
        }
    }

    /// Grant `id`.
    pub fn get(&self, id: u32) -> Option<&Grant> {
        match self.slots.get(id as usize) {
            Some(Slot::Used(g)) => Some(g),
            _ => None,
        }
    }

    /// Grant `id` if it is still the one an entry `label` of cell
    /// `holder`'s `/run/rhizo` names. An entry outlives its grant, whose
    /// number another may have taken since.
    #[inline]
    pub fn entry(&self, holder: u32, label: &[u8], id: u32) -> Option<&Grant> {
        self.get(id)
            .filter(|g| g.holder == holder && g.label.as_bytes() == label)
    }

    pub(crate) fn used(&self, id: u32) -> &Grant {
        self.get(id).expect("a grant of the table")
    }

    fn used_mut(&mut self, id: u32) -> &mut Grant {
        match &mut self.slots[id as usize] {
            Slot::Used(g) => g,
            Slot::Free(_) => panic!("a grant of the table"),
        }
    }

    /// Every grant with its number.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &Grant)> {
        self.slots.iter().enumerate().filter_map(|(i, s)| match s {
            Slot::Used(g) => Some((i as u32, g)),
            Slot::Free(_) => None,
        })
    }

    /// The grants cell `cell` holds, by number.
    pub fn held_by(&self, cell: u32) -> impl Iterator<Item = (u32, &Grant)> {
        under(&self.by_holder, cell)
            .iter()
            .map(|&(_, id)| (id, self.used(id)))
    }

    /// How many handles and how many channel endpoints `cell` holds.
    fn counts(&self, cell: u32) -> (u32, u32) {
        self.held_by(cell)
            .fold((0, 0), |(h, c), (_, g)| match g.object {
                Object::Endpoint(_) => (h, c + 1),
                _ => (h + 1, c),
            })
    }

    /// The registered terms of accelerator `id`.
    fn accel(&self, id: u32) -> Option<&AccelTerms> {
        self.accels.iter().find(|a| a.0 == id).map(|a| &a.1)
    }

    /// Registers accelerator `id` (the host, design D24): the models it
    /// serves and the capacity the broker bound for it, against which the
    /// host's own grants of it are admitted.
    pub fn register_accel(&mut self, id: u32, terms: AccelTerms) -> Result<(), Error> {
        if self.accel(id).is_some() {
            return Err(Error::Exists);
        }
        reserve(&mut self.accels, 1)?;
        self.accels.push((id, terms));
        Ok(())
    }

    /// Removes accelerator `id` and every handle on it.
    pub fn unregister_accel(&mut self, id: u32, gone: Gone) {
        self.accels.retain(|a| a.0 != id);
        self.object_gone(Object::Accel(id), gone);
    }

    /// The checks every new grant passes, whoever makes it: rights of its
    /// kind, a live holder and object, control never delivered to the
    /// cell it names or a descendant (design D2), its chain and its
    /// holder's handles within bounds (D19).
    fn valid(&self, tree: &Tree, g: &Grant) -> Result<(), Error> {
        if !g.object.rights().contains(g.rights) {
            return Err(Error::Invalid);
        }
        if !matches!(g.object, Object::Accel(_)) && g.accel != AccelTerms::default() {
            return Err(Error::Invalid);
        }
        if tree.get(g.holder).is_none() {
            return Err(Error::NotFound);
        }
        if let Object::Cell(x) = g.object {
            if tree.get(x).is_none() {
                return Err(Error::NotFound);
            }
            if g.rights.any(Rights::CONTROL) && (g.holder == x || tree.is_ancestor(x, g.holder)) {
                return Err(Error::Denied);
            }
        }
        if u32::from(g.depth) > CHAIN_MAX {
            return Err(Error::TooDeep);
        }
        let (handles, channels) = self.counts(g.holder);
        let full = match g.object {
            Object::Endpoint(_) => channels >= CHANNELS_MAX,
            _ => handles >= HANDLES_MAX,
        };
        if full {
            return Err(Error::TooManyHandles);
        }
        Ok(())
    }

    /// A grant from `ask`, on `object`, by `grantor`, under `parent`.
    fn made(object: Object, ask: Ask, grantor: u32, parent: Option<&Grant>, at: u32) -> Grant {
        Grant {
            object,
            rights: ask.rights,
            depth: parent.map_or(1, |p| p.depth.saturating_add(1)),
            holder: ask.holder,
            grantor,
            parent: if parent.is_some() { at } else { NIL },
            first_child: NIL,
            next_sibling: NIL,
            label: ask.label,
            accel: ask.accel,
        }
    }

    /// Room for `n` more grants; nothing fails from here to their insertion.
    fn room(&mut self, n: usize) -> Result<(), Error> {
        // Each grant counts along two chains of ancestors, and a move after
        // it along one more.
        let chains = (2 * n + 1).saturating_mul(DEPTH_MAX as usize);
        reserve(&mut self.ends.list, chains)?;
        reserve(&mut self.slots, n)?;
        reserve(&mut self.by_holder, n)?;
        reserve(&mut self.by_object, n)?;
        reserve(&mut self.by_grantor, n)
    }

    /// Adds grant `id`, with `g`'s holder, object and grantor, to the
    /// indices (room made).
    fn index(&mut self, id: u32, g: Rec) {
        put(&mut self.by_holder, (g.holder, id));
        put(&mut self.by_object, (g.object, id));
        if g.grantor != HOST {
            put(&mut self.by_grantor, (g.grantor, id));
        }
    }

    /// Removes grant `id`, with `g`'s holder, object and grantor, from the
    /// indices.
    fn unindex(&mut self, id: u32, g: Rec) {
        take(&mut self.by_holder, (g.holder, id));
        take(&mut self.by_object, (g.object, id));
        take(&mut self.by_grantor, (g.grantor, id));
    }

    /// Puts `g` in a slot (room made) and links it under its parent.
    fn insert(&mut self, tree: &Tree, mut g: Grant) -> u32 {
        let parent = g.parent;
        let keys = Rec::of(&g);
        self.count(tree, keys);
        if parent != NIL {
            g.next_sibling = self.used(parent).first_child;
        }
        let id = if self.free != NIL {
            let id = self.free;
            let Slot::Free(next) = self.slots[id as usize] else {
                unreachable!("the free list holds free slots");
            };
            self.free = next;
            self.slots[id as usize] = Slot::Used(g);
            id
        } else {
            self.slots.push(Slot::Used(g));
            (self.slots.len() - 1) as u32
        };
        if parent != NIL {
            self.used_mut(parent).first_child = id;
        }
        self.index(id, keys);
        id
    }

    /// Frees slot `id` and returns its grant (links left as they were).
    fn release(&mut self, id: u32) -> Grant {
        let g = self.free_slot(id);
        self.uncount(Rec::of(&g));
        self.unindex(id, Rec::of(&g));
        g
    }

    /// Frees slot `id` and returns its grant, left in the indices until
    /// [`unindex_freed`](Self::unindex_freed).
    fn free_slot(&mut self, id: u32) -> Grant {
        let slot = core::mem::replace(&mut self.slots[id as usize], Slot::Free(self.free));
        self.free = id;
        match slot {
            Slot::Used(g) => g,
            Slot::Free(_) => unreachable!("a grant of the table"),
        }
    }

    /// The cells whose subtree holds handle ends that `r` adds: its holder
    /// and, for a handle on a cell, that cell.
    fn chains(r: Rec) -> [u32; 2] {
        match r.object {
            Object::Cell(y) => [r.holder, y],
            _ => [r.holder, HOST],
        }
    }

    /// Counts grant `r` along its cells' ancestors (room made).
    fn count(&mut self, tree: &Tree, r: Rec) {
        for x in Self::chains(r) {
            self.ends_up(tree, x, 1);
        }
    }

    /// Adds `n` to `x`'s count and its ancestors' in `tree` (room made).
    fn ends_up(&mut self, tree: &Tree, mut x: u32, n: u32) {
        while x != HOST {
            let parent = tree.get(x).map_or(HOST, |c| c.parent());
            match self.ends.find(x) {
                Ok(i) => {
                    let e = &mut self.ends.list[i];
                    if e.count == 0 {
                        e.parent = parent;
                        self.ends.zeros -= 1;
                    }
                    e.count += n;
                }
                Err(i) => self.ends.list.insert(
                    i,
                    End {
                        cell: x,
                        parent,
                        count: n,
                    },
                ),
            }
            x = parent;
        }
    }

    /// Takes grant `r` out of the counts, along the parents it was counted
    /// along.
    fn uncount(&mut self, r: Rec) {
        for x in Self::chains(r) {
            self.ends_down(x, 1);
        }
    }

    /// Takes `n` from `x`'s count and its counted ancestors'.
    fn ends_down(&mut self, x: u32, n: u32) {
        self.ends.down(x, n);
    }

    /// How many handle ends cell `x`'s subtree holds (design D10, P1).
    fn ends_of(&self, x: u32) -> u32 {
        self.ends.find(x).map_or(0, |i| self.ends.list[i].count)
    }

    /// Makes room for [`moved`](Self::moved), before the tree changes.
    pub fn room_to_move(&mut self) -> Result<(), Error> {
        reserve(&mut self.ends.list, DEPTH_MAX as usize)
    }

    /// Cell `top` moved in `tree` (a re-parenting or a promotion): its
    /// subtree's handle ends leave its old ancestors for its new ones
    /// (room made by [`room_to_move`](Self::room_to_move)).
    pub fn moved(&mut self, tree: &Tree, top: u32) {
        let Ok(i) = self.ends.find(top) else {
            return;
        };
        let End { parent, count, .. } = self.ends.list[i];
        let now = tree.get(top).map_or(HOST, |n| n.parent());
        if parent == now || count == 0 {
            return;
        }
        self.ends_down(parent, count);
        let i = self.ends.find(top).expect("its own count stays");
        self.ends.list[i].parent = now;
        self.ends_up(tree, now, count);
    }

    /// Takes one unit of the exposure check's work (design D10, P2).
    #[inline(always)]
    fn spend(&self, n: u32) -> Result<(), Error> {
        let left = self.work.left.load(Ordering::Relaxed);
        if left < n {
            self.work.left.store(0, Ordering::Relaxed);
            return Err(Error::TooComplex);
        }
        self.work.left.store(left - n, Ordering::Relaxed);
        Ok(())
    }

    /// A check begins: outside a hold, with the whole bound.
    fn begin_check(&self) {
        if self.work.holds.load(Ordering::Relaxed) == 0 {
            self.work.left.store(CHECK_WORK_MAX, Ordering::Relaxed);
        }
    }

    /// The kernel took the lock the grants are checked under: every check
    /// until [`end_hold`](Self::end_hold) shares one bound of work (design
    /// D10, P2). Holds nest; the outermost refills.
    pub fn begin_hold(&self) {
        if self.work.holds.fetch_add(1, Ordering::Relaxed) == 0 {
            self.work.left.store(CHECK_WORK_MAX, Ordering::Relaxed);
        }
    }

    /// The hold [`begin_hold`](Self::begin_hold) opened ends.
    pub fn end_hold(&self) {
        self.work.holds.fetch_sub(1, Ordering::Relaxed);
    }

    /// The work the last check outside a hold did, or the checks of the
    /// hold open (the benchmarks' unit of work).
    pub fn work_spent(&self) -> u32 {
        CHECK_WORK_MAX - self.work.left.load(Ordering::Relaxed)
    }

    /// Takes the grants of freed slots out of the indices, one pass over
    /// each, where removing each would shift each index once per grant.
    fn unindex_freed(&mut self, cells: bool) {
        fn kept<K>(slots: &[Slot], index: &mut Vec<(K, u32)>) {
            index.retain(|e| matches!(slots[e.1 as usize], Slot::Used(_)));
        }
        // The freed grants' handle ends leave the counts as they leave the
        // indices, which hold them grouped by cell: one walk per cell. Ends
        // on other objects than cells are counted along their holders only.
        Self::kept_counted(&self.slots, &mut self.by_holder, |&h| h, &mut self.ends);
        match cells {
            true => Self::kept_counted(
                &self.slots,
                &mut self.by_object,
                |o| match o {
                    Object::Cell(y) => *y,
                    _ => HOST,
                },
                &mut self.ends,
            ),
            false => kept(&self.slots, &mut self.by_object),
        }
        kept(&self.slots, &mut self.by_grantor);
    }

    /// Keeps the entries of `index` whose grants are used, and takes the
    /// others out of the counts of cell `cell` of their key, a run of
    /// equal cells at a time.
    fn kept_counted<K>(
        slots: &[Slot],
        index: &mut Vec<(K, u32)>,
        cell: impl Fn(&K) -> u32,
        ends: &mut Ends,
    ) {
        let (mut run, mut n) = (HOST, 0);
        index.retain(|e| {
            if matches!(slots[e.1 as usize], Slot::Used(_)) {
                return true;
            }
            let x = cell(&e.0);
            if x != run {
                ends.down(run, n);
                (run, n) = (x, 0);
            }
            n += 1;
            false
        });
        ends.down(run, n);
    }

    /// Checks `g` (with the exposure check) and adds it.
    fn add(&mut self, tree: &Tree, g: Grant) -> Result<u32, Error> {
        self.valid(tree, &g)?;
        self.room(1)?;
        let edge = [Rec::of(&g)];
        self.exposed(tree, &[g.holder], &edge)?;
        Ok(self.insert(tree, g))
    }

    /// Makes a grant derived from no other, at `by`'s request (design D9):
    /// the host grants any object; a cell grants only to itself or a
    /// descendant, a handle on a descendant or an endpoint of a channel it
    /// made; only the host grants accelerators, within what it registered
    /// (design D24), and views (D11, until cells make requests in phase
    /// 4). Refused if a flow edge it adds breaks a cell's exposure ceiling
    /// (design D8).
    pub fn grant(
        &mut self,
        tree: &Tree,
        channels: &Channels,
        by: Actor,
        object: Object,
        ask: Ask,
    ) -> Result<u32, Error> {
        let grantor = match by {
            Actor::Host => HOST,
            Actor::Cell(a) => a,
        };
        if let Object::Endpoint(e) = object {
            let owner = channels.owner(e >> 1).ok_or(Error::NotFound)?;
            if by != Actor::Host && owner != grantor {
                return Err(Error::Denied);
            }
        }
        if let Actor::Cell(a) = by {
            let mine = |c: u32| c == a || tree.is_ancestor(a, c);
            match object {
                Object::Cell(x) if tree.get(x).is_some() && !tree.is_ancestor(a, x) => {
                    return Err(Error::Denied);
                }
                Object::Accel(_) | Object::View(_) => return Err(Error::Denied),
                _ => {}
            }
            if tree.get(ask.holder).is_some() && !mine(ask.holder) {
                return Err(Error::Denied);
            }
        }
        if let Object::Accel(id) = object {
            let terms = self.accel(id).ok_or(Error::NotFound)?;
            if ask.accel.models & !terms.models != 0 {
                return Err(Error::Denied);
            }
            let granted = self
                .on(object)
                .filter(|(_, g)| g.parent == NIL)
                .try_fold(ask.accel.budget, |sum, (_, g)| sum.add(g.accel.budget));
            if !granted.is_some_and(|b| b.fits(terms.budget)) {
                return Err(Error::Budget);
            }
        }
        self.add(tree, Self::made(object, ask, grantor, None, NIL))
    }

    /// The child of grant `from` that `ask` describes, by its holder `by`:
    /// at most its rights and, for an accelerator, at most its models and
    /// a budget carved from what it has free (its budget less its
    /// children's and `usage(from)`).
    fn derived(&self, by: u32, from: u32, ask: Ask, usage: AccelUse) -> Result<Grant, Error> {
        let src = self.get(from).ok_or(Error::NotFound)?;
        if src.holder != by {
            return Err(Error::Denied);
        }
        if !src.rights.contains(ask.rights) {
            return Err(Error::Denied);
        }
        if let Object::Accel(_) = src.object {
            if ask.accel.models & !src.accel.models != 0 {
                return Err(Error::Denied);
            }
            let free = self
                .children_of(from)
                .try_fold(usage(from), |sum, c| sum.add(self.used(c).accel.budget))
                .and_then(|taken| src.accel.budget.left(taken));
            if !free.is_some_and(|f| ask.accel.budget.fits(f)) {
                return Err(Error::Budget);
            }
        }
        Ok(Self::made(src.object, ask, by, Some(src), from))
    }

    /// The grants derived directly from `id`, newest first.
    fn children_of(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let mut at = self.used(id).first_child;
        core::iter::from_fn(move || {
            (at != NIL).then(|| {
                let id = at;
                at = self.used(id).next_sibling;
                id
            })
        })
    }

    /// Attenuation (design D9): cell `by` derives from its grant `from` a
    /// grant with at most its rights (models, budget), held by itself or
    /// given to a descendant. No request yields more than `from` holds.
    pub fn derive(
        &mut self,
        tree: &Tree,
        by: u32,
        from: u32,
        ask: Ask,
        usage: AccelUse,
    ) -> Result<u32, Error> {
        if ask.holder != by && !tree.is_ancestor(by, ask.holder) {
            return Err(Error::Denied);
        }
        let g = self.derived(by, from, ask, usage)?;
        self.add(tree, g)
    }

    /// Transfer (design D9): cell `by` sends its grant `from` over its
    /// endpoint grant `over`, which needs the carry right, to `ask.holder`,
    /// a holder of the peer endpoint. The receiver gets a grant derived
    /// from `from`, with `by` as grantor, so `by` can revoke it.
    pub fn transfer(
        &mut self,
        tree: &Tree,
        by: u32,
        from: u32,
        over: u32,
        ask: Ask,
        usage: AccelUse,
    ) -> Result<u32, Error> {
        let o = self.get(over).ok_or(Error::NotFound)?;
        let Object::Endpoint(e) = o.object else {
            return Err(Error::Invalid);
        };
        if o.holder != by || !o.rights.contains(Rights::CARRY) {
            return Err(Error::Denied);
        }
        let peer = Object::Endpoint(e ^ 1);
        if !self.held_by(ask.holder).any(|(_, g)| g.object == peer) {
            return Err(Error::Denied);
        }
        let g = self.derived(by, from, ask, usage)?;
        self.add(tree, g)
    }

    /// Opening a channel to a cell (design D10): cell `by`, through its
    /// grant `via` on a cell `t` with the message right, gives channel
    /// `ch`, which it made, to itself and to `t`, one endpoint each with
    /// the send and receive rights, both granted by `by` (so `by` can
    /// revoke them). Refused, changing nothing: `via` not `by`'s or without
    /// the message right, `ch` not `by`'s, either holder's channels at
    /// their bound, or a flow edge that breaks a cell's exposure ceiling
    /// (design D8). Returns the grants of `by`'s endpoint and of `t`'s.
    pub fn open_channel(
        &mut self,
        tree: &Tree,
        channels: &Channels,
        by: u32,
        via: u32,
        ch: u32,
    ) -> Result<(u32, u32), Error> {
        let v = self.get(via).ok_or(Error::NotFound)?;
        let Object::Cell(t) = v.object else {
            return Err(Error::Invalid);
        };
        if v.holder != by || !v.rights.contains(Rights::MESSAGE) {
            return Err(Error::Denied);
        }
        if channels.owner(ch) != Some(by) {
            return Err(Error::Denied);
        }
        let [e0, e1] = Channels::endpoints(ch);
        let ends = |e, holder| {
            let ask = Ask {
                rights: Rights::SEND | Rights::RECEIVE,
                holder,
                ..Ask::default()
            };
            Self::made(Object::Endpoint(e), ask, by, None, NIL)
        };
        let (mine, theirs) = (ends(e0, by), ends(e1, t));
        self.valid(tree, &mine)?;
        self.valid(tree, &theirs)?;
        // A cell opening a channel to itself holds both ends.
        if t == by && self.counts(by).1 + 2 > CHANNELS_MAX {
            return Err(Error::TooManyHandles);
        }
        self.room(2)?;
        self.exposed(tree, &[by, t], &[Rec::of(&mine), Rec::of(&theirs)])?;
        Ok((self.insert(tree, mine), self.insert(tree, theirs)))
    }

    /// The grants on `object`, by number.
    pub fn on(&self, object: Object) -> impl Iterator<Item = (u32, &Grant)> {
        under(&self.by_object, object)
            .iter()
            .map(|&(_, id)| (id, self.used(id)))
    }

    /// The exposure check (design D8) for a flow of information from cell
    /// `from` to cell `to` once, which leaves no handle: a snapshot view
    /// (D11), whose files `to` keeps. `Denied` if a cell's ceiling would
    /// not hold the egress it lets the data reach.
    pub fn admits_flow(&self, tree: &Tree, from: u32, to: u32) -> Result<(), Error> {
        if tree.get(from).is_none() || tree.get(to).is_none() {
            return Err(Error::NotFound);
        }
        let edge = Rec {
            holder: to,
            object: Object::Cell(from),
            rights: Rights::OBSERVE,
            grantor: HOST,
        };
        self.exposed(tree, &[to], &[edge])
    }

    /// Whether cell `holder` holds a grant on `object` with every right of
    /// `rights`.
    pub fn holds(&self, holder: u32, object: Object, rights: Rights) -> bool {
        self.held_by(holder)
            .any(|(_, g)| g.object == object && g.rights.contains(rights))
    }

    /// A message carrying grant `id` (made by [`transfer`](Self::transfer)
    /// for one holder of the endpoint it was sent to) is taken by `holder`,
    /// another holder of that endpoint `on`: `id` becomes `holder`'s, with
    /// the checks every new grant passes (bounds, control never flowing up,
    /// the exposure check). Refused, changing nothing, if `holder` holds no
    /// grant on `on` with the receive right.
    pub fn rehome(&mut self, tree: &Tree, id: u32, holder: u32, on: Object) -> Result<(), Error> {
        let g = self.get(id).ok_or(Error::NotFound)?;
        let was = g.holder;
        if was == holder {
            return Ok(());
        }
        if !self
            .held_by(holder)
            .any(|(_, r)| r.object == on && r.rights.contains(Rights::RECEIVE))
        {
            return Err(Error::Denied);
        }
        let mut moved = g.clone();
        moved.holder = holder;
        self.valid(tree, &moved)?;
        // The check runs with the old holder's edge still in the table:
        // removing an edge only narrows what anyone reaches.
        self.exposed(tree, &[holder], &[Rec::of(&moved)])?;
        reserve(&mut self.ends.list, 2 * DEPTH_MAX as usize)?;
        self.ends_down(was, 1);
        self.ends_up(tree, holder, 1);
        // Out of the index and back: it has the room.
        take(&mut self.by_holder, (was, id));
        put(&mut self.by_holder, (holder, id));
        self.used_mut(id).holder = holder;
        Ok(())
    }

    /// Unlinks grant `id` from its parent's children.
    fn detach(&mut self, id: u32) {
        let (parent, next) = {
            let g = self.used(id);
            (g.parent, g.next_sibling)
        };
        if parent == NIL {
            return;
        }
        if self.used(parent).first_child == id {
            self.used_mut(parent).first_child = next;
        } else {
            let mut at = self.used(parent).first_child;
            while self.used(at).next_sibling != id {
                at = self.used(at).next_sibling;
            }
            self.used_mut(at).next_sibling = next;
        }
    }

    /// The deepest first descendant of `id`, where a walk in post-order
    /// starts.
    fn first_leaf(&self, mut id: u32) -> u32 {
        while self.used(id).first_child != NIL {
            id = self.used(id).first_child;
        }
        id
    }

    /// The grant after `at` in a post-order walk of `root`'s derivation
    /// subtree (`NIL` after `root`).
    fn after(&self, at: u32, root: u32) -> u32 {
        if at == root {
            return NIL;
        }
        let g = self.used(at);
        match g.next_sibling {
            NIL => g.parent,
            s => self.first_leaf(s),
        }
    }

    /// Whether `root`'s derivation subtree holds at least `n` grants.
    fn holds_at_least(&self, root: u32, n: usize) -> bool {
        let mut at = self.first_leaf(root);
        for _ in 1..n {
            at = self.after(at, root);
            if at == NIL {
                return false;
            }
        }
        true
    }

    /// Removes grant `id` with its derivation subtree, in post-order and
    /// without allocating: at a cost proportional to its size, the indices
    /// passed over once for a subtree of [`BATCH`] grants or more (a
    /// handle passed on many times) rather than shifted once per grant.
    fn remove_tree(&mut self, id: u32, gone: Gone) {
        let batch = self.holds_at_least(id, BATCH);
        self.detach(id);
        let mut at = self.first_leaf(id);
        let mut cells = false;
        while at != NIL {
            let then = self.after(at, id);
            let g = if batch {
                self.free_slot(at)
            } else {
                self.release(at)
            };
            cells |= matches!(g.object, Object::Cell(_));
            gone(at, &g);
            at = then;
        }
        if batch {
            self.unindex_freed(cells);
        }
    }

    /// Revokes grant `id` and everything derived from it, at `by`'s request
    /// (design D9): the host any grant, a cell those whose grantor is
    /// itself or a cell of its subtree.
    pub fn revoke(&mut self, tree: &Tree, by: Actor, id: u32, gone: Gone) -> Result<(), Error> {
        let g = self.get(id).ok_or(Error::NotFound)?;
        if let Actor::Cell(a) = by
            && g.grantor != a
            && (g.grantor == HOST || !tree.is_ancestor(a, g.grantor))
        {
            return Err(Error::Denied);
        }
        self.remove_tree(id, gone);
        Ok(())
    }

    /// Revokes every grant cell `by` derived from its grant `id`, which it
    /// keeps (`revoke(fd)`, design D9).
    pub fn revoke_derived(&mut self, by: u32, id: u32, gone: Gone) -> Result<(), Error> {
        if self.get(id).ok_or(Error::NotFound)?.holder != by {
            return Err(Error::Denied);
        }
        loop {
            let c = self.used(id).first_child;
            if c == NIL {
                return Ok(());
            }
            self.remove_tree(c, gone);
        }
    }

    /// Cell `by` drops its grant `id` (`unlink`, a close): what was derived
    /// from it stays, now derived from its parent, so whoever could revoke
    /// it still can.
    pub fn unlink(&mut self, by: u32, id: u32) -> Result<Grant, Error> {
        if self.get(id).ok_or(Error::NotFound)?.holder != by {
            return Err(Error::Denied);
        }
        Ok(self.drop_one(id))
    }

    fn drop_one(&mut self, id: u32) -> Grant {
        self.detach(id);
        let (parent, first) = {
            let g = self.used(id);
            (g.parent, g.first_child)
        };
        let mut c = first;
        let mut last = NIL;
        while c != NIL {
            self.shorten(c);
            let g = self.used_mut(c);
            g.parent = parent;
            last = c;
            c = g.next_sibling;
            if parent == NIL {
                g.next_sibling = NIL;
            }
        }
        if parent != NIL && last != NIL {
            let head = self.used(parent).first_child;
            self.used_mut(last).next_sibling = head;
            self.used_mut(parent).first_child = first;
        }
        self.release(id)
    }

    /// Shortens by one the chains of grant `top` and its subtree (its
    /// parent leaves the chain), in pre-order without allocating.
    fn shorten(&mut self, top: u32) {
        let mut at = top;
        loop {
            self.used_mut(at).depth -= 1;
            let c = self.used(at).first_child;
            if c != NIL {
                at = c;
                continue;
            }
            loop {
                if at == top {
                    return;
                }
                let s = self.used(at).next_sibling;
                if s != NIL {
                    at = s;
                    break;
                }
                at = self.used(at).parent;
            }
        }
    }

    /// Removes every grant on `object` (it ended). They form whole
    /// derivation trees, since a derived grant names its source's object.
    pub fn object_gone(&mut self, object: Object, gone: Gone) {
        while let Some(&(_, id)) = under(&self.by_object, object).first() {
            let g = self.release(id);
            gone(id, &g);
        }
    }

    /// Cell `id` left the tree: the handles on it are revoked and those it
    /// held dropped (what was derived from them stays, as after
    /// [`unlink`](Self::unlink)).
    pub fn cell_gone(&mut self, id: u32, gone: Gone) {
        self.object_gone(Object::Cell(id), gone);
        while let Some(&(_, g)) = under(&self.by_holder, id).first() {
            let x = self.drop_one(g);
            gone(g, &x);
        }
    }

    /// Gives the cells `copies`, just made as copies of `source` (design
    /// D13, D24), the handles they inherit: for each of the source's cell
    /// handles and views (D11: copies share its live mounts), a grant
    /// derived from it with the same grantor, rights and label, all or
    /// none; on a view `stored` names, a volume on disk, with the right to
    /// read alone (design D8 of `add-volumes`). A copy inherits no accelerator handle (D24), no
    /// control handle on the source's descendants (D13) and no channel
    /// endpoint: an endpoint whose peer is outside the copy reads as reset
    /// there, and a channel within the source is copied as a new one with
    /// its messages, which its own grants then name. Returns, for each
    /// grant made, `(source's grant, copy, copy's grant)`: the kernel points
    /// the copy's `/run/rhizo/cell/<label>` entries at its own.
    pub fn inherit(
        &mut self,
        tree: &Tree,
        source: u32,
        copies: &[u32],
        stored: impl Fn(u32) -> bool,
    ) -> Result<Vec<(u32, u32, u32)>, Error> {
        if tree.get(source).is_none() || copies.iter().any(|&c| tree.get(c).is_none()) {
            return Err(Error::NotFound);
        }
        let kept = |g: &Grant| match g.object {
            Object::Cell(x) => !(g.rights.any(Rights::CONTROL) && tree.is_ancestor(source, x)),
            Object::View(_) => true,
            Object::Endpoint(_) | Object::Accel(_) => false,
        };
        let n = self.held_by(source).filter(|(_, g)| kept(g)).count();
        // Nothing to inherit: no grant made, no exposure to check.
        if n == 0 {
            return Ok(Vec::new());
        }
        if copies.iter().any(|&c| self.held_by(c).next().is_some()) {
            return Err(Error::Exists);
        }
        let mut new: Vec<(u32, Grant)> = Vec::new();
        let mut edges: Vec<Rec> = Vec::new();
        reserve(&mut new, n * copies.len())?;
        reserve(&mut edges, n * copies.len())?;
        for (id, g) in self.held_by(source).filter(|(_, g)| kept(g)) {
            let rights = match g.object {
                Object::View(v) if stored(v) => g.rights.intersection(Rights::READ),
                _ => g.rights,
            };
            for &c in copies {
                let ask = Ask {
                    rights,
                    holder: c,
                    label: g.label.clone(),
                    accel: AccelTerms::default(),
                };
                let copy = Self::made(g.object, ask, g.grantor, Some(g), id);
                self.valid(tree, &copy)?;
                edges.push(Rec::of(&copy));
                new.push((id, copy));
            }
        }
        let mut out = Vec::new();
        reserve(&mut out, new.len())?;
        self.room(new.len())?;
        self.exposed(tree, copies, &edges)?;
        for (from, g) in new {
            let holder = g.holder;
            out.push((from, holder, self.insert(tree, g)));
        }
        Ok(out)
    }

    /// Gives copy `copy` of cell `source` (design D13), for each endpoint
    /// pair `(from, to)` of `ends` (an endpoint of a channel the source
    /// holds whole, and that endpoint's place in the channel made for the
    /// copy), a grant on `to` for each of the source's grants on `from`,
    /// with its rights, label and grantor, derived from none (the channel
    /// is new): all or none. Returns `(source's grant, copy's grant)` pairs
    /// in the order of `ends`.
    pub fn copy_endpoints(
        &mut self,
        tree: &Tree,
        source: u32,
        copy: u32,
        ends: &[(u32, u32)],
    ) -> Result<Vec<(u32, u32)>, Error> {
        let mut new: Vec<(u32, Grant)> = Vec::new();
        for &(from, to) in ends {
            for (id, g) in self.held_by(source) {
                if g.object != Object::Endpoint(from) {
                    continue;
                }
                let ask = Ask {
                    rights: g.rights,
                    holder: copy,
                    label: g.label.clone(),
                    accel: AccelTerms::default(),
                };
                reserve(&mut new, 1)?;
                new.push((
                    id,
                    Self::made(Object::Endpoint(to), ask, g.grantor, None, NIL),
                ));
            }
        }
        let (_, channels) = self.counts(copy);
        if channels as usize + new.len() > CHANNELS_MAX as usize {
            return Err(Error::TooManyHandles);
        }
        let mut edges = Vec::new();
        reserve(&mut edges, new.len())?;
        for (_, g) in &new {
            self.valid(tree, g)?;
            edges.push(Rec::of(g));
        }
        let mut out = Vec::new();
        reserve(&mut out, new.len())?;
        self.room(new.len())?;
        self.exposed(tree, &[copy], &edges)?;
        for (old, g) in new {
            out.push((old, self.insert(tree, g)));
        }
        Ok(out)
    }

    /// Cell `old` came back as `new` (a resume in the boot that suspended
    /// it, design D13): the grants it holds, made, or is named by follow
    /// it.
    pub fn rekey(&mut self, old: u32, new: u32) {
        if old == new {
            return;
        }
        // Each entry out of its index and back under `new`: it has the
        // room.
        // Its own handle ends: the entries moved under it as holder and as
        // object.
        let mut own = 0;
        while let Some(id) = first_under(&self.by_holder, old) {
            take(&mut self.by_holder, (old, id));
            put(&mut self.by_holder, (new, id));
            self.used_mut(id).holder = new;
            own += 1;
        }
        while let Some(id) = first_under(&self.by_grantor, old) {
            take(&mut self.by_grantor, (old, id));
            put(&mut self.by_grantor, (new, id));
            self.used_mut(id).grantor = new;
        }
        let (was, now) = (Object::Cell(old), Object::Cell(new));
        while let Some(id) = first_under(&self.by_object, was) {
            take(&mut self.by_object, (was, id));
            put(&mut self.by_object, (now, id));
            self.used_mut(id).object = now;
            own += 1;
        }
        // Its count follows it, in the room its old entry left.
        if let Ok(i) = self.ends.find(old) {
            let mut e = self.ends.list.remove(i);
            e.cell = new;
            let list = &mut self.ends.list;
            match list.last() {
                // A new number is most often the highest.
                Some(l) if l.cell > new => {
                    let at = list.partition_point(|x| x.cell < new);
                    list.insert(at, e);
                }
                _ => list.push(e),
            }
            // Its descendants' counts name it as their parent only if its
            // count holds more than its own ends (a count at 0 is never
            // followed up).
            if e.count == own {
                return;
            }
            for e in &mut self.ends.list {
                if e.parent == old {
                    e.parent = new;
                }
            }
        }
    }

    /// Whether the grants hold under `tree` around the cells `cells` (after
    /// a change the kernel made to the tree, such as a move, design D8):
    /// no control handle on a cell held by it or a descendant, and every
    /// exposure that could reach them within its ceiling. `Denied` if not.
    ///
    /// `cells` holds every cell whose ancestors changed (a subtree that
    /// moved): only their grants can newly have control flowing up, so only
    /// theirs are checked, through the holder index (change
    /// `grant-gone-index`).
    pub fn admits(&self, tree: &Tree, cells: &[u32]) -> Result<(), Error> {
        self.admits_after(tree, cells)
    }

    /// Whether cell `root`, just promoted ([`Ended::promoted`]), may keep
    /// its handles: [`admits`](Self::admits) over its subtree. One with no
    /// handle end in its subtree passes on its own (lemma 1 of design D10
    /// of `park-idle-cells`): it costs nothing and is never refused for
    /// work. One whose subtree cannot be listed for want of memory is
    /// refused.
    ///
    /// [`Ended::promoted`]: crate::Ended::promoted
    pub fn admits_promoted(&self, tree: &Tree, root: u32) -> Result<(), Error> {
        if self.ends_of(root) == 0 {
            return Ok(());
        }
        self.admits(tree, &tree.subtree(root)?)
    }

    /// [`admits`](Self::admits) for the tree as `change`, planned on
    /// `tree`, would leave it, looked up through the change rather than
    /// made on a copy (design D9 of `park-idle-cells`).
    pub fn admits_change(&self, tree: &Tree, change: &Change) -> Result<(), Error> {
        self.admits_after(After::new(tree, change), change.cells())
    }

    fn admits_after<'a>(&self, tree: impl Shape<'a>, cells: &[u32]) -> Result<(), Error> {
        // A leaf with no handle held by it or on it, such as a child just
        // made, has one flow edge: to its parent, its ancestor. It reaches
        // no other cell, and whoever reaches it comes through the parent,
        // whose egress its own is within. So only its own ceiling and its
        // parent's egress are checked, without the walk (design D9 of
        // `park-idle-cells`).
        if let [leaf] = *cells
            && tree.children(leaf).next().is_none()
            && self.held_by(leaf).next().is_none()
            && self.on(Object::Cell(leaf)).next().is_none()
        {
            let (egress, parent) = (tree.egress(leaf), tree.parent(leaf));
            let within = egress.within(tree.ceiling(leaf))
                && (parent == HOST || egress.within(tree.egress(parent)));
            return if within { Ok(()) } else { Err(Error::Denied) };
        }
        for (_, g) in cells.iter().flat_map(|&c| self.held_by(c)) {
            if let Object::Cell(x) = g.object
                && g.rights.any(Rights::CONTROL)
                && (g.holder == x || tree.is_ancestor(x, g.holder))
            {
                return Err(Error::Denied);
            }
        }
        exposure::exposed(self, tree, cells, &[])
    }

    /// The exposure check (design D8) with the grants `extra` added, for
    /// every cell that could reach one of `starts`: the cells it reaches
    /// along flow edges, without entering one of its ancestors, have
    /// egress within its ceiling. Only cells connected to `starts` can have
    /// a reach that changed, so only they are checked.
    fn exposed(&self, tree: &Tree, starts: &[u32], extra: &[Rec]) -> Result<(), Error> {
        exposure::exposed(self, tree, starts, extra)
    }

    /// Checks the table's invariants (design D19) under `tree` and
    /// `channels`: links, chains and the free list consistent; every
    /// holder and object live; rights of their kind, a derived grant's
    /// rights and terms within its parent's, children's budgets within
    /// their parent's and the host's grants within what it registered;
    /// handles within their bounds; control never flowing up; every
    /// exposure within its ceiling.
    pub fn check(&self, tree: &Tree, channels: &Channels) -> Result<(), &'static str> {
        let mut free = 0;
        let mut at = self.free;
        while at != NIL {
            match self.slots.get(at as usize) {
                Some(Slot::Free(next)) => at = *next,
                _ => return Err("a broken free list"),
            }
            free += 1;
            if free > self.slots.len() {
                return Err("a free list in a loop");
            }
        }
        if free != self.slots.len() - self.iter().count() {
            return Err("free slots off the free list");
        }
        let mut holders: Vec<(u32, u32)> = self.iter().map(|(i, g)| (g.holder, i)).collect();
        let mut objects: Vec<(Object, u32)> = self.iter().map(|(i, g)| (g.object, i)).collect();
        let mut grantors: Vec<(u32, u32)> = self
            .iter()
            .filter(|(_, g)| g.grantor != HOST)
            .map(|(i, g)| (g.grantor, i))
            .collect();
        holders.sort_unstable();
        objects.sort_unstable();
        grantors.sort_unstable();
        if holders != self.by_holder || objects != self.by_object || grantors != self.by_grantor {
            return Err("an index off the table");
        }
        for (id, g) in self.iter() {
            if !g.object.rights().contains(g.rights) {
                return Err("a right of another kind");
            }
            if tree.get(g.holder).is_none() {
                return Err("a holder not in the tree");
            }
            let live = match g.object {
                Object::Cell(x) => tree.get(x).is_some(),
                Object::Endpoint(e) => channels.owner(e >> 1).is_some(),
                Object::Accel(a) => self.accel(a).is_some(),
                // The kernel's: a view lives while a handle names it.
                Object::View(_) => true,
            };
            if !live {
                return Err("a handle on an object that ended");
            }
            if let Object::Cell(x) = g.object
                && g.rights.any(Rights::CONTROL)
                && (g.holder == x || tree.is_ancestor(x, g.holder))
            {
                return Err("control flowing up");
            }
            if g.depth == 0 || u32::from(g.depth) > CHAIN_MAX {
                return Err("a chain out of bounds");
            }
            let mut sum = Some(AccelBudget::ZERO);
            for c in self.children_of(id) {
                let c = self.get(c).ok_or("a child not in the table")?;
                if c.parent != id || c.depth != g.depth + 1 || c.object != g.object {
                    return Err("a child's parent, chain or object is wrong");
                }
                if !g.rights.contains(c.rights) || c.accel.models & !g.accel.models != 0 {
                    return Err("a derived grant wider than its source");
                }
                sum = sum.and_then(|s| s.add(c.accel.budget));
            }
            if !sum.is_some_and(|s| s.fits(g.accel.budget)) {
                return Err("children's budgets over their source's");
            }
            if g.parent == NIL {
                if g.depth != 1 {
                    return Err("a chain without a parent");
                }
            } else if !self.children_of(g.parent).any(|c| c == id) {
                return Err("a grant missing from its parent's children");
            }
            let (handles, endpoints) = self.counts(g.holder);
            if handles > HANDLES_MAX || endpoints > CHANNELS_MAX {
                return Err("handles over their bounds");
            }
        }
        for (a, terms) in &self.accels {
            let granted = self
                .iter()
                .filter(|(_, g)| g.object == Object::Accel(*a) && g.parent == NIL)
                .try_fold(AccelBudget::ZERO, |s, (_, g)| {
                    (g.accel.models & !terms.models == 0)
                        .then_some(())
                        .and_then(|_| s.add(g.accel.budget))
                });
            if !granted.is_some_and(|s| s.fits(terms.budget)) {
                return Err("the host's grants over what it registered");
            }
        }
        if self.ends != self.ends_afresh(tree)
            || self.ends.zeros != self.ends.list.iter().filter(|e| e.count == 0).count()
        {
            return Err("handle ends counted other than afresh");
        }
        let cells: Vec<u32> = tree.iter().map(|n| n.id()).collect();
        if self.exposed(tree, &cells, &[]).is_err() {
            return Err("an exposure over its ceiling");
        }
        Ok(())
    }

    /// The counts of handle ends, made afresh from the grants and `tree`.
    fn ends_afresh(&self, tree: &Tree) -> Ends {
        let mut fresh = Grants::new();
        for (_, g) in self.iter() {
            fresh.ends.list.reserve(2 * DEPTH_MAX as usize);
            fresh.count(tree, Rec::of(g));
        }
        fresh.ends
    }
}

/// What the exposure check and the indices need of a grant.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rec {
    holder: u32,
    object: Object,
    rights: Rights,
    grantor: u32,
}

impl Rec {
    fn of(g: &Grant) -> Self {
        Self {
            holder: g.holder,
            object: g.object,
            rights: g.rights,
            grantor: g.grantor,
        }
    }
}

/// Tests: the bounded check and the oracle on one grant about to be made.
#[cfg(test)]
impl Grants {
    /// The exposure check of a grant of `rights` on `object` to `holder`
    /// about to be made, bounded and by the oracle.
    pub(crate) fn exposed_both(
        &self,
        tree: &Tree,
        holder: u32,
        object: Object,
        rights: Rights,
    ) -> (Result<(), Error>, Result<(), Error>) {
        let edge = [Rec {
            holder,
            object,
            rights,
            grantor: HOST,
        }];
        (
            self.exposed(tree, &[holder], &edge),
            oracle::exposed(self, tree, &[holder], &edge),
        )
    }
}

/// The number of the first entry of `index` under `key`, if any: one
/// search, where [`under`] takes two.
fn first_under<K: Ord + Copy>(index: &[(K, u32)], key: K) -> Option<u32> {
    let lo = index.partition_point(|e| e.0 < key);
    index.get(lo).filter(|e| e.0 == key).map(|e| e.1)
}
