//! The file blocks a volume holds in memory (design D5 of `add-volumes`):
//! a fixed number, those written and not yet on disk among them.

use super::Shared;
use crate::{BLOCK, Block, Ino};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use core::ops::Bound::{Excluded, Unbounded};

/// A block of a file: its inode and its place in it.
pub(crate) type Key = (Ino, u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    /// Being read by the request of this tag; its data is not there yet.
    Loading(u32),
    /// As on disk: it can be dropped.
    Clean,
    /// Written since the last commit began.
    Dirty,
    /// Part of the commit under way, not on disk yet.
    Writing,
}

#[derive(Debug, Clone)]
pub(crate) struct Slot {
    pub(crate) state: State,
    pub(crate) data: Shared,
    /// Times eviction passes it by: one after each use, two for a block
    /// just read, which a waiting call has not used yet.
    chances: u8,
}

/// Changed blocks that begin a commit, whatever the cache holds (32 MiB).
pub(crate) const COMMIT_BLOCKS: usize = 1 << 13;

/// The cache of one volume.
#[derive(Debug, Clone)]
pub(crate) struct Cache {
    slots: BTreeMap<Key, Slot>,
    /// Most blocks held.
    limit: usize,
    /// How many slots are in state [`State::Clean`], and in
    /// [`State::Dirty`].
    clean: usize,
    dirty: usize,
    /// Blocks of the commit under way that their slot no longer holds
    /// (written again or removed since): they take memory too.
    copies: usize,
    /// Where eviction goes on.
    hand: Key,
    /// The data of slots being read.
    zero: Shared,
}

impl Cache {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            slots: BTreeMap::new(),
            limit,
            clean: 0,
            dirty: 0,
            copies: 0,
            hand: (0, 0),
            zero: Arc::new(Box::new([0; BLOCK])),
        }
    }

    pub(crate) fn state(&self, key: Key) -> Option<State> {
        self.slots.get(&key).map(|s| s.state)
    }

    /// Whether as many blocks wait for the next commit as one may hold.
    /// Two commits then fit in the cache, and beginning one, a single call,
    /// stays short ([`COMMIT_BLOCKS`]).
    pub(crate) fn is_full_of_changes(&self) -> bool {
        self.dirty >= (self.limit / 2).min(COMMIT_BLOCKS)
    }

    /// Blocks held.
    pub(crate) fn held(&self) -> usize {
        self.slots.len() + self.copies
    }

    /// Block `key`, if its data is there; counts as a use.
    pub(crate) fn hit(&mut self, key: Key) -> Option<&Block> {
        let slot = self.slots.get_mut(&key)?;
        if matches!(slot.state, State::Loading(_)) {
            return None;
        }
        slot.chances = 1;
        Some(&slot.data)
    }

    /// Makes room for one more block, dropping a clean one if needed.
    pub(crate) fn make_room(&mut self) -> bool {
        while self.held() >= self.limit {
            if self.clean == 0 {
                return false;
            }
            let next = self
                .slots
                .range_mut((Excluded(self.hand), Unbounded))
                .next();
            let Some((&key, slot)) = next else {
                // Around: the first key can only be the root's, no file.
                self.hand = (0, 0);
                continue;
            };
            self.hand = key;
            if slot.state != State::Clean {
                continue;
            }
            match slot.chances.checked_sub(1) {
                Some(left) => slot.chances = left,
                None => self.remove(key),
            }
        }
        true
    }

    /// Notes that request `tag` reads block `key`, which is not held, for
    /// which there is room.
    pub(crate) fn load(&mut self, key: Key, tag: u32) {
        let slot = Slot {
            state: State::Loading(tag),
            data: self.zero.clone(),
            chances: 0,
        };
        self.slots.insert(key, slot);
    }

    /// Takes the data request `tag` read for `key`, unless the block was
    /// written or removed meanwhile.
    pub(crate) fn loaded(&mut self, key: Key, tag: u32, read: impl FnOnce(&mut Block)) {
        if let Some(slot) = self.slots.get_mut(&key)
            && slot.state == State::Loading(tag)
        {
            let mut data = Box::new([0; BLOCK]);
            read(&mut data);
            *slot = Slot {
                state: State::Clean,
                data: Arc::new(data),
                chances: 2,
            };
            self.clean += 1;
        }
    }

    /// Lets `fill` change block `key`, whose data is there or, if not, is
    /// zeros, and has room; the block is then dirty. Whether `fill` did;
    /// if not, the block is as before.
    pub(crate) fn write(&mut self, key: Key, fill: impl FnOnce(&mut Block) -> bool) -> bool {
        let old = self.state(key);
        if matches!(old, None | Some(State::Loading(_))) {
            let mut data = Box::new([0; BLOCK]);
            if !fill(&mut data) {
                return false;
            }
            let slot = Slot {
                state: State::Dirty,
                data: Arc::new(data),
                chances: 1,
            };
            self.slots.insert(key, slot);
            self.dirty += 1;
            return true;
        }
        let slot = self.slots.get_mut(&key).expect("held");
        // A block being written stays as it is for the commit: this makes
        // a copy of it.
        let before = (old == Some(State::Writing)).then(|| slot.data.clone());
        let data = Arc::make_mut(&mut slot.data);
        if !fill(data) {
            // Part of it may have changed. The disk still has a clean
            // block, and the commit its own; a dirty one is as after any
            // write that stopped half way.
            match before {
                Some(data) => slot.data = data,
                None if old == Some(State::Clean) => self.remove(key),
                None => {}
            }
            return false;
        }
        slot.state = State::Dirty;
        slot.chances = 1;
        match old {
            Some(State::Clean) => self.clean -= 1,
            Some(State::Writing) => self.copies += 1,
            _ => return true,
        }
        self.dirty += 1;
        true
    }

    /// Forgets block `key`.
    pub(crate) fn remove(&mut self, key: Key) {
        match self.slots.remove(&key).map(|s| s.state) {
            Some(State::Clean) => self.clean -= 1,
            Some(State::Dirty) => self.dirty -= 1,
            Some(State::Writing) => self.copies += 1,
            Some(State::Loading(_)) | None => {}
        }
    }

    /// Forgets the blocks of file `ino` from `first` on.
    pub(crate) fn remove_from(&mut self, ino: Ino, first: u32) {
        while let Some((&key, _)) = self.slots.range((ino, first)..=(ino, u32::MAX)).next() {
            self.remove(key);
        }
    }

    /// Hands every dirty block to `take` as the commit that begins has it.
    pub(crate) fn begin(&mut self, mut take: impl FnMut(Key, &Shared)) {
        for (&key, slot) in &mut self.slots {
            if slot.state == State::Dirty {
                slot.state = State::Writing;
                take(key, &slot.data);
            }
        }
        self.dirty = 0;
    }

    /// Block `key` of the commit under way is on disk.
    pub(crate) fn written(&mut self, key: Key) {
        match self.slots.get_mut(&key) {
            Some(slot) if slot.state == State::Writing => {
                slot.state = State::Clean;
                self.clean += 1;
            }
            _ => self.copies -= 1,
        }
    }
}
