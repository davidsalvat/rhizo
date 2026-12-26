//! Cells stopped by walks over a subtree (design D3 of `tree-in-parts`).
//!
//! A walk that kills, suspends or ends a large subtree marks its top; from
//! then on, the pick takes a cell of the subtree out instead of running it,
//! and files it here, in the table of the outermost marked walk above it.
//! The table is reserved before the mark with the walk's count as its room
//! and never grows, so filing a cell allocates nothing. A cell has one
//! place per table, however many times it is filed, taken and filed again:
//! its key keeps its place, and the index is never removed from (no
//! tombstones). Like [`Scheduler`](crate::Scheduler), it reads no clock
//! and no random source: the caller passes the key that mixes the index.

use alloc::boxed::Box;
use alloc::vec::Vec;

/// An index slot that holds no key.
const FREE: u32 = u32::MAX;

/// The stopped cells of one walk: a place for each cell it counted, the
/// walk that stopped the cell there, and an index from key to place.
#[derive(Debug)]
pub struct Stopped<T> {
    /// The cells, by place, given from the front.
    cells: Box<[Option<T>]>,
    /// The number of the walk that stopped the cell at each place.
    walk: Box<[u32]>,
    /// `(key, place)` by slot, linear probing, at most half full; a free
    /// slot has place [`FREE`].
    index: Box<[(u32, u32)]>,
    /// Places given so far.
    given: u32,
    /// Places that hold a cell.
    held: u32,
    /// Mixes keys into slots, so that no cell chooses where its key goes.
    mix: u64,
}

/// A slice of `n` copies of `v`, or `None` without memory for it.
fn reserve<V: Clone>(n: usize, v: V) -> Option<Box<[V]>> {
    let mut s = Vec::new();
    s.try_reserve_exact(n).ok()?;
    s.resize(n, v);
    Some(s.into_boxed_slice())
}

impl<T> Stopped<T> {
    /// A table with room for `room` cells, its index mixed by `mix`, or
    /// `None` without memory for it (the caller checks the memory first,
    /// as cells take it).
    pub fn reserve(room: usize, mix: u64) -> Option<Self> {
        if room >= FREE as usize {
            return None;
        }
        let mut cells = Vec::new();
        cells.try_reserve_exact(room).ok()?;
        cells.resize_with(room, || None);
        let slots = (2 * room).next_power_of_two();
        Some(Self {
            cells: cells.into_boxed_slice(),
            walk: reserve(room, 0)?,
            index: reserve(slots, (0, FREE))?,
            given: 0,
            held: 0,
            mix,
        })
    }

    /// The slot where `key` is, or the free slot where it would go.
    fn slot(&self, key: u32) -> usize {
        let mask = self.index.len() - 1;
        let mut x = (u64::from(key) ^ self.mix).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        x ^= x >> 32;
        x = x.wrapping_mul(0xd6e8_feb8_6659_fd93);
        x ^= x >> 29;
        let mut slot = x as usize & mask;
        while self.index[slot].1 != FREE && self.index[slot].0 != key {
            slot = (slot + 1) & mask;
        }
        slot
    }

    /// The place of `key`, if it was ever filed here.
    fn place(&self, key: u32) -> Option<usize> {
        let (_, place) = self.index[self.slot(key)];
        (place != FREE).then_some(place as usize)
    }

    /// Files `cell`, stopped by walk `walk`: at its key's place if it had
    /// one, else at the next place. Gives the cell back when the table has
    /// no room for a new key or its place is full, which the walks'
    /// bookkeeping rules out (the caller runs it and counts it).
    pub fn file(&mut self, key: u32, walk: u32, cell: T) -> Result<(), T> {
        let slot = self.slot(key);
        let place = match self.index[slot].1 {
            FREE if (self.given as usize) < self.cells.len() => {
                self.index[slot] = (key, self.given);
                self.given += 1;
                self.given as usize - 1
            }
            FREE => {
                debug_assert!(false, "no room for cell {key}");
                return Err(cell);
            }
            place => place as usize,
        };
        if self.cells[place].is_some() {
            debug_assert!(false, "cell {key} filed twice");
            return Err(cell);
        }
        self.walk[place] = walk;
        self.put(place, cell);
        Ok(())
    }

    /// Puts back `cell`, taken with [`take`](Self::take), at its place,
    /// with the walk that stopped it unchanged; gives it back if its key
    /// has no empty place here.
    pub fn restore(&mut self, key: u32, cell: T) -> Result<(), T> {
        match self.place(key) {
            Some(place) if self.cells[place].is_none() => {
                self.put(place, cell);
                Ok(())
            }
            _ => Err(cell),
        }
    }

    fn put(&mut self, place: usize, cell: T) {
        self.cells[place] = Some(cell);
        self.held += 1;
    }

    /// Takes the cell of `key` out, if it is here; its key keeps its place.
    pub fn take(&mut self, key: u32) -> Option<T> {
        let cell = self.cells[self.place(key)?].take()?;
        self.held -= 1;
        Some(cell)
    }

    /// Applies `f` to the cell of `key` where it lies (a wake), if it is
    /// here.
    pub fn apply(&mut self, key: u32, f: impl FnOnce(&mut T)) -> bool {
        match self.place(key).and_then(|p| self.cells[p].as_mut()) {
            Some(cell) => {
                f(cell);
                true
            }
            None => false,
        }
    }

    /// Gives `out` the cells that walk `walk` stopped, of `most` places
    /// from place `from` on (one part): the place to go on from, or `None`
    /// once every place was seen.
    pub fn put_back_own(
        &mut self,
        walk: u32,
        from: usize,
        most: usize,
        mut out: impl FnMut(T),
    ) -> Option<usize> {
        let end = from.saturating_add(most).min(self.given as usize);
        for place in from..end {
            if self.walk[place] == walk
                && let Some(cell) = self.cells[place].take()
            {
                self.held -= 1;
                out(cell);
            }
        }
        (end < self.given as usize).then_some(end)
    }

    /// No place holds a cell (the table may be freed).
    pub fn is_empty(&self) -> bool {
        self.held == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use proptest::prelude::*;

    #[derive(Debug, Clone, PartialEq)]
    struct Cell {
        key: u32,
        wakes: u32,
    }

    fn cell(key: u32) -> Cell {
        Cell { key, wakes: 0 }
    }

    #[test]
    fn a_key_keeps_its_place_however_often_it_is_filed() {
        let mut t = Stopped::reserve(2, 7).unwrap();
        for walk in 0..100 {
            assert_eq!(t.file(5, walk, cell(5)), Ok(()));
            assert_eq!(t.take(5), Some(cell(5)));
        }
        assert_eq!(t.file(6, 1, cell(6)), Ok(()));
        assert_eq!(t.take(5), None);
        assert!(!t.is_empty());
    }

    #[test]
    #[should_panic(expected = "no room")]
    fn a_key_past_the_room_is_refused() {
        let mut t = Stopped::reserve(1, 0).unwrap();
        assert_eq!(t.file(1, 1, cell(1)), Ok(()));
        let _ = t.file(2, 1, cell(2));
    }

    #[test]
    #[should_panic(expected = "filed twice")]
    fn a_full_place_is_refused() {
        let mut t = Stopped::reserve(2, 0).unwrap();
        assert_eq!(t.file(1, 1, cell(1)), Ok(()));
        let _ = t.file(1, 1, cell(1));
    }

    #[test]
    fn a_restored_cell_keeps_the_walk_that_stopped_it() {
        let mut t = Stopped::reserve(3, 1).unwrap();
        assert_eq!(t.file(1, 10, cell(1)), Ok(()));
        assert_eq!(t.file(2, 11, cell(2)), Ok(()));
        let c = t.take(1).unwrap();
        assert_eq!(t.restore(1, c), Ok(()));
        assert_eq!(t.restore(1, cell(1)), Err(cell(1)), "its place is full");
        assert_eq!(t.restore(3, cell(3)), Err(cell(3)), "never filed");
        let mut out = Vec::new();
        assert_eq!(t.put_back_own(10, 0, 10, |c| out.push(c)), None);
        assert_eq!(out, [cell(1)]);
        assert!(!t.is_empty());
        assert_eq!(t.take(2), Some(cell(2)));
        assert!(t.is_empty());
    }

    #[test]
    fn a_wake_reaches_a_stopped_cell_only() {
        let mut t = Stopped::reserve(1, 3).unwrap();
        assert!(!t.apply(4, |c: &mut Cell| c.wakes += 1));
        assert_eq!(t.file(4, 1, cell(4)), Ok(()));
        assert!(t.apply(4, |c| c.wakes += 1));
        let c = t.take(4).unwrap();
        assert_eq!(c.wakes, 1);
        assert!(!t.apply(4, |c| c.wakes += 1), "taken out");
    }

    #[test]
    fn put_back_goes_by_parts_and_skips_other_walks() {
        let mut t = Stopped::reserve(10, 9).unwrap();
        for key in 0..10 {
            assert_eq!(t.file(key, key % 2, cell(key)), Ok(()));
        }
        let mut out = Vec::new();
        let mut from = Some(0);
        let mut parts = 0;
        while let Some(f) = from {
            from = t.put_back_own(0, f, 4, |c| out.push(c.key));
            parts += 1;
        }
        assert_eq!(out, [0, 2, 4, 6, 8]);
        assert_eq!(parts, 3);
        for key in (1..10).step_by(2) {
            assert_eq!(t.take(key), Some(cell(key)));
        }
        assert!(t.is_empty());
    }

    #[test]
    fn keys_chosen_far_apart_are_all_found() {
        let room = 4096;
        let mut t = Stopped::reserve(room, 0x1234_5678).unwrap();
        for i in 0..room as u32 {
            assert_eq!(t.file(i * 4096, 1, cell(i * 4096)), Ok(()));
        }
        for i in 0..room as u32 {
            assert_eq!(t.take(i * 4096), Some(cell(i * 4096)));
        }
    }

    #[test]
    fn a_room_too_large_is_refused_before_allocating() {
        assert!(Stopped::<Cell>::reserve(u32::MAX as usize, 0).is_none());
        let mut t = Stopped::<Cell>::reserve(0, 0).unwrap();
        assert_eq!(t.take(1), None);
        assert!(t.is_empty());
    }

    // A model of the walks' bookkeeping (design D3 to D5 of
    // `tree-in-parts`) over a random tree in one domain, with the real
    // table: every walk seals its top at once, waits for the walks open
    // inside it, counts, reserves and marks; the pick files a cell under a
    // mark in the outermost marked walk's table.

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Kind {
        Kill,
        Suspend,
        End,
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Phase {
        Sealed,
        Counted(usize),
        Marked,
        /// Mark cleared, putting back its cells from this place on.
        Ending(usize),
    }

    struct Walk {
        id: u32,
        kind: Kind,
        top: u32,
        phase: Phase,
        table: Option<Stopped<Cell>>,
        /// Nodes left to visit, children first, the next one last.
        cursor: Vec<u32>,
        kept: Vec<Cell>,
    }

    #[derive(Debug)]
    enum State {
        Running(Cell),
        Asleep(Cell),
        /// In the table of the walk with this number.
        Stopped(u32),
        /// In the `kept` list of the suspend with this number.
        Kept(u32),
        Suspended,
        Dead,
    }

    struct Node {
        parent: Option<u32>,
        children: Vec<u32>,
        state: State,
        wakes: u32,
    }

    #[derive(Default)]
    struct Model {
        nodes: BTreeMap<u32, Node>,
        walks: Vec<Walk>,
        keys: u32,
        ids: u32,
        mix: u64,
    }

    impl Model {
        fn add(&mut self, parent: Option<u32>) {
            let key = self.keys;
            self.keys += 1;
            let state = State::Running(cell(key));
            let node = Node {
                parent,
                children: Vec::new(),
                state,
                wakes: 0,
            };
            self.nodes.insert(key, node);
            if let Some(p) = parent {
                self.nodes.get_mut(&p).unwrap().children.push(key);
            }
        }

        fn nth(&self, i: u16) -> Option<u32> {
            let n = self.nodes.len();
            (n > 0).then(|| *self.nodes.keys().nth(i as usize % n).unwrap())
        }

        /// `n` and its ancestors, from `n` up.
        fn above(&self, n: u32) -> Vec<u32> {
            let mut up = vec![n];
            while let Some(p) = self.nodes[up.last().unwrap()].parent {
                up.push(p);
            }
            up
        }

        fn under(&self, n: u32, top: u32) -> bool {
            self.above(n).contains(&top)
        }

        /// The walks whose subtree holds `n`, in a phase `f` accepts.
        fn covering(&self, n: u32, f: impl Fn(Phase) -> bool) -> Vec<usize> {
            let up = self.above(n);
            (0..self.walks.len())
                .filter(|&w| up.contains(&self.walks[w].top) && f(self.walks[w].phase))
                .collect()
        }

        /// Whether `v` is open inside `w`.
        fn inside(&self, v: usize, w: usize) -> bool {
            let (v, w) = (&self.walks[v], &self.walks[w]);
            v.id != w.id && self.under(v.top, w.top) && (v.top != w.top || v.id > w.id)
        }

        fn waits(&self, w: usize) -> bool {
            (0..self.walks.len()).any(|v| self.inside(v, w))
        }

        /// The innermost and the outermost marked walks above `n`.
        fn marked(&self, n: u32) -> Option<(usize, usize)> {
            let m = self.covering(n, |p| p == Phase::Marked);
            let order = |w: &usize| (self.above(self.walks[*w].top).len(), self.walks[*w].id);
            let inner = m.iter().copied().max_by_key(order)?;
            Some((inner, m.iter().copied().min_by_key(order)?))
        }

        /// The one table a lookup of `n` probes.
        fn owner(&self, n: u32) -> Option<usize> {
            let with = self.covering(n, |p| matches!(p, Phase::Marked | Phase::Ending(_)));
            let t: Vec<usize> = with
                .into_iter()
                .filter(|&w| self.walks[w].table.is_some())
                .collect();
            assert!(t.len() <= 1, "cell {n} under {} tables", t.len());
            t.first().copied()
        }

        fn walk(&self, id: u32) -> usize {
            self.walks.iter().position(|w| w.id == id).unwrap()
        }

        fn post(&self, top: u32, out: &mut Vec<u32>) {
            for &c in &self.nodes[&top].children {
                self.post(c, out);
            }
            out.push(top);
        }

        fn live(&self, top: u32) -> usize {
            let mut all = Vec::new();
            self.post(top, &mut all);
            all.iter()
                .filter(|n| {
                    let s = &self.nodes[n].state;
                    !matches!(s, State::Suspended | State::Dead)
                })
                .count()
        }

        fn open(&mut self, kind: Kind, top: u32) {
            let ws = self.covering(top, |_| true);
            match kind {
                Kind::Suspend if !ws.is_empty() => return, // busy
                Kind::Kill if ws.iter().any(|&w| self.walks[w].kind != Kind::Suspend) => {
                    return; // answered by the kill or end above
                }
                Kind::Kill
                    if ws.iter().any(|&w| {
                        self.walks[w].phase != Phase::Marked || self.walks[w].top == top
                    }) =>
                {
                    return; // waits for the mark above, or for the suspend
                }
                _ => {}
            }
            self.ids += 1;
            let walk = Walk {
                id: self.ids,
                kind,
                top,
                phase: Phase::Sealed,
                table: None,
                cursor: Vec::new(),
                kept: Vec::new(),
            };
            self.walks.push(walk);
        }

        fn mark(&mut self, w: usize) {
            let mut cursor = Vec::new();
            self.post(self.walks[w].top, &mut cursor);
            cursor.reverse();
            self.walks[w].cursor = cursor;
            self.walks[w].phase = Phase::Marked;
        }

        /// The cell of `n` out of wherever it is.
        fn take_out(&mut self, n: u32) -> Option<Cell> {
            let owner = self.owner(n);
            let wakes = self.nodes[&n].wakes;
            let c =
                match core::mem::replace(&mut self.nodes.get_mut(&n).unwrap().state, State::Dead) {
                    State::Running(c) | State::Asleep(c) => c,
                    State::Stopped(id) => {
                        let w = owner.expect("a stopped cell's table is found");
                        assert_eq!(self.walks[w].id, id, "cell {n} looked up in another table");
                        self.walks[w]
                            .table
                            .as_mut()
                            .unwrap()
                            .take(n)
                            .expect("stopped cell in its table")
                    }
                    State::Kept(id) => {
                        let w = self.walk(id);
                        let i = self.walks[w].kept.iter().position(|c| c.key == n).unwrap();
                        self.walks[w].kept.swap_remove(i)
                    }
                    s @ (State::Suspended | State::Dead) => {
                        self.nodes.get_mut(&n).unwrap().state = s;
                        return None;
                    }
                };
            assert_eq!((c.key, c.wakes), (n, wakes), "a wake was lost");
            Some(c)
        }

        fn remove(&mut self, n: u32) {
            let node = self.nodes.remove(&n).unwrap();
            assert!(node.children.is_empty(), "children first");
            if let Some(p) = node.parent {
                self.nodes.get_mut(&p).unwrap().children.retain(|&c| c != n);
            }
        }

        /// One step of walk `w`: at most `most` nodes or cells.
        fn advance(&mut self, w: usize, most: usize, refuse: u32) {
            let id = self.walks[w].id;
            match self.walks[w].phase {
                Phase::Sealed => {
                    if self.waits(w) {
                        return;
                    }
                    let top = self.walks[w].top;
                    if self.covering(top, |p| p == Phase::Marked).is_empty() {
                        self.walks[w].phase = Phase::Counted(self.live(top));
                    } else {
                        self.mark(w); // a kill inside a suspend
                    }
                }
                Phase::Counted(count) => {
                    self.walks[w].table = Some(Stopped::reserve(count, self.mix).unwrap());
                    self.mark(w);
                }
                Phase::Marked => {
                    for _ in 0..most {
                        let Some(n) = self.walks[w].cursor.pop() else {
                            break;
                        };
                        if !self.nodes.contains_key(&n) {
                            continue; // ended by a kill inside
                        }
                        let c = self.take_out(n);
                        if self.walks[w].kind != Kind::Suspend {
                            self.remove(n);
                        } else if let Some(c) = c {
                            let s = if (n ^ refuse).is_multiple_of(4) {
                                self.walks[w].kept.push(c);
                                State::Kept(id)
                            } else {
                                State::Suspended
                            };
                            self.nodes.get_mut(&n).unwrap().state = s;
                        }
                    }
                    if !self.walks[w].cursor.is_empty() || self.waits(w) {
                        return;
                    }
                    if self.walks[w].kind == Kind::Suspend {
                        for c in core::mem::take(&mut self.walks[w].kept) {
                            let key = c.key;
                            self.nodes.get_mut(&key).unwrap().state = State::Running(c);
                        }
                        self.walks[w].phase = Phase::Ending(0);
                    } else {
                        self.free(w);
                    }
                }
                Phase::Ending(from) => {
                    let mut back = Vec::new();
                    let table = self.walks[w].table.as_mut().unwrap();
                    match table.put_back_own(id, from, most, |c| back.push(c)) {
                        Some(next) => self.walks[w].phase = Phase::Ending(next),
                        None => self.walks[w].phase = Phase::Ending(usize::MAX),
                    }
                    for c in back {
                        let node = self.nodes.get_mut(&c.key).unwrap();
                        assert!(matches!(node.state, State::Stopped(o) if o == id));
                        node.state = State::Running(c);
                    }
                    if self.walks[w].phase == Phase::Ending(usize::MAX) {
                        self.free(w);
                    }
                }
            }
        }

        fn free(&mut self, w: usize) {
            let walk = self.walks.remove(w);
            if let Some(t) = walk.table {
                assert!(t.is_empty(), "walk {} left stopped cells", walk.id);
            }
        }

        /// The pick: a cell under a mark is filed, never run.
        fn pick(&mut self, n: u32) {
            if !matches!(self.nodes[&n].state, State::Running(_)) {
                return;
            }
            let Some((inner, outer)) = self.marked(n) else {
                return;
            };
            let owner = self
                .owner(n)
                .expect("the outermost marked walk owns a table");
            assert_eq!(owner, outer);
            let (walk, id) = (self.walks[inner].id, self.walks[owner].id);
            let node = self.nodes.get_mut(&n).unwrap();
            let State::Running(c) = core::mem::replace(&mut node.state, State::Stopped(id)) else {
                unreachable!()
            };
            let table = self.walks[owner].table.as_mut().unwrap();
            assert!(table.file(n, walk, c).is_ok(), "cell {n} found no place");
        }

        fn wake(&mut self, n: u32) {
            let owner = self.owner(n);
            let node = self.nodes.get_mut(&n).unwrap();
            node.wakes += 1;
            match &mut node.state {
                State::Running(c) | State::Asleep(c) => {
                    c.wakes += 1;
                    let c = c.clone();
                    node.state = State::Running(c);
                }
                State::Stopped(_) => {
                    let table = self.walks[owner.unwrap()].table.as_mut().unwrap();
                    assert!(table.apply(n, |c| c.wakes += 1), "a wake was lost");
                }
                State::Kept(_) | State::Suspended | State::Dead => node.wakes -= 1,
            }
        }

        /// The host borrows a stopped cell and gives it back, at its place
        /// or through a run queue.
        fn borrow(&mut self, n: u32, queue: bool) {
            let State::Stopped(id) = self.nodes[&n].state else {
                return;
            };
            let c = self.take_out(n).unwrap();
            if queue {
                self.nodes.get_mut(&n).unwrap().state = State::Running(c);
            } else {
                let w = self.walk(id);
                let table = self.walks[w].table.as_mut().unwrap();
                assert!(
                    table.restore(n, c).is_ok(),
                    "a borrowed cell lost its place"
                );
                self.nodes.get_mut(&n).unwrap().state = State::Stopped(id);
            }
        }

        fn exit(&mut self, n: u32) {
            if !matches!(self.nodes[&n].state, State::Running(_)) {
                return;
            }
            let covered = !self.covering(n, |_| true).is_empty();
            if covered || !self.nodes[&n].children.is_empty() {
                self.nodes.get_mut(&n).unwrap().state = State::Dead;
                if !covered {
                    self.open(Kind::End, n);
                }
            } else {
                self.remove(n);
            }
        }

        fn check(&self) {
            for (&n, node) in &self.nodes {
                match &node.state {
                    State::Running(c) | State::Asleep(c) => {
                        assert_eq!((c.key, c.wakes), (n, node.wakes));
                    }
                    &State::Stopped(id) => assert_eq!(self.owner(n), Some(self.walk(id))),
                    _ => {}
                }
            }
        }

        fn run(&mut self, op: Op) {
            match op {
                Op::Open(k, i) => {
                    let kind = if k { Kind::Kill } else { Kind::Suspend };
                    if let Some(n) = self.nth(i) {
                        self.open(kind, n);
                    }
                }
                Op::Advance(i, most, refuse) => {
                    if !self.walks.is_empty() {
                        let w = i as usize % self.walks.len();
                        self.advance(w, most as usize, refuse);
                    }
                }
                Op::GiveUp(i) => {
                    let w = i as usize % self.walks.len().max(1);
                    if self
                        .walks
                        .get(w)
                        .is_some_and(|w| w.kind == Kind::Suspend && w.phase == Phase::Marked)
                    {
                        self.walks[w].cursor.clear();
                    }
                }
                Op::Node(what, i, near) => {
                    let under: Vec<u32> = match near {
                        true => self
                            .nodes
                            .keys()
                            .copied()
                            .filter(|&n| !self.covering(n, |_| true).is_empty())
                            .collect(),
                        false => Vec::new(),
                    };
                    let n = match under.len() {
                        0 => self.nth(i),
                        len => Some(under[i as usize % len]),
                    };
                    let Some(n) = n else { return };
                    match what {
                        0..=3 => self.pick(n),
                        4 => {
                            let node = self.nodes.get_mut(&n).unwrap();
                            if let State::Running(c) = &node.state {
                                node.state = State::Asleep(c.clone());
                            }
                        }
                        5 => self.wake(n),
                        6 => self.borrow(n, false),
                        7 => self.borrow(n, true),
                        8 => {
                            let free = self.covering(n, |_| true).is_empty();
                            let running = matches!(self.nodes[&n].state, State::Running(_));
                            if free && running && self.nodes.len() < 150 {
                                self.add(Some(n));
                            }
                        }
                        _ => self.exit(n),
                    }
                }
            }
            self.check();
        }

        /// Every walk runs to its end; no stopped cell is left.
        fn drain(&mut self) {
            for _ in 0..100_000 {
                if self.walks.is_empty() {
                    break;
                }
                for w in (0..self.walks.len()).rev() {
                    if w < self.walks.len() {
                        self.advance(w, 64, 1);
                    }
                }
                self.check();
            }
            assert!(self.walks.is_empty(), "walks never ended");
            for (n, node) in &self.nodes {
                assert!(
                    !matches!(node.state, State::Stopped(_) | State::Kept(_)),
                    "cell {n} left stopped"
                );
            }
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum Op {
        /// Open a kill (`true`) or a suspend at a node.
        Open(bool, u16),
        /// Wait, count, mark, a part, or a part of putting back.
        Advance(u16, u8, u32),
        GiveUp(u16),
        /// Pick, sleep, wake, borrow, fork or exit a node's cell, one
        /// under a walk if `true` and there is one.
        Node(u8, u16, bool),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            2 => (any::<bool>(), any::<u16>()).prop_map(|(k, i)| Op::Open(k, i)),
            4 => (any::<u16>(), 1u8..4, any::<u32>()).prop_map(|(i, m, r)| Op::Advance(i, m, r)),
            1 => any::<u16>().prop_map(Op::GiveUp),
            16 => (0u8..10, any::<u16>(), any::<bool>()).prop_map(|(w, i, n)| Op::Node(w, i, n)),
        ]
    }

    fn model(parents: &[u16], mix: u64, ops: &[Op]) {
        let mut m = Model {
            mix,
            ..Model::default()
        };
        for (i, &p) in parents.iter().enumerate() {
            let parent = (i > 0 && p % 4 != 0).then(|| u32::from(p) % i as u32);
            m.add(parent);
        }
        for &op in ops {
            m.run(op);
        }
        m.drain();
    }

    proptest! {
        /// Walks opening, sealing, waiting, counting, marking, stopping
        /// cells, their parts and their puts back, beside cells that
        /// sleep, wake, are borrowed, fork and exit, over a random tree:
        /// every cell is filed within its table's room, a cell under a
        /// mark is never run, a lookup probes the one table that holds
        /// the cell, no wake is lost, and no stopped cell is left once
        /// every walk ended.
        #[test]
        fn walks_keep_every_stopped_cell_in_one_place(
            parents in proptest::collection::vec(any::<u16>(), 1..60),
            mix in any::<u64>(),
            ops in proptest::collection::vec(op(), 1..500),
        ) {
            model(&parents, mix, &ops);
        }
    }
}
