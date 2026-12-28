//! A parked user half: its page tables freed, what they mapped kept as a
//! list (design D3 of `park-idle-cells`).
//!
//! The list holds every entry of the user half that the hierarchy does not
//! own a table below: leaves (pages) and entries of tables it may not
//! write through (shared ones, under the copy-on-write invariant), each
//! with the one reference the hierarchy held. Its own tables, those it
//! reached through writable table entries, and its root are freed.
//! Unparking builds new own tables on the paths to the entries and writes
//! the same entry words back: the same frames, permissions and marks, and
//! the same references. Nothing is copied.

use super::{ENTRIES, Frames, drop_entry, held, index};
use crate::FRAME_SIZE;
use crate::paging::{EntryFormat, MapError, PageSize, PageTable};
use alloc::vec::Vec;
use rhizo_hal::PhysicalMemory;

/// Levels below a parked entry's own are in the low bits of its address
/// word, which is page-aligned.
const LEVEL_BITS: u64 = 0b11;

/// A user half with no page tables (design D3 of `park-idle-cells`): 16
/// bytes per entry, in ascending address order.
#[derive(Debug, PartialEq, Eq)]
pub struct Parked {
    /// `(virtual address | level, entry word)`: the entry the hierarchy
    /// held at that address in a table of that level (3 is the root's).
    entries: Vec<(u64, u64)>,
}

impl Parked {
    /// Entries kept.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing was mapped.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Bytes of kernel memory the list holds.
    pub fn bytes(&self) -> usize {
        self.entries.capacity() * core::mem::size_of::<(u64, u64)>()
    }

    /// The entries, as `(virtual address, level, entry word)`.
    pub fn entries(&self) -> impl Iterator<Item = (u64, u32, u64)> + '_ {
        self.entries
            .iter()
            .map(|&(at, e)| (at & !LEVEL_BITS, (at & LEVEL_BITS) as u32, e))
    }

    /// The page tables [`unpark`](Self::unpark) builds, its root included.
    pub fn tables(&self) -> u64 {
        let mut last = [u64::MAX; 3];
        let mut count = 1;
        for (virt, level, _) in self.entries() {
            // The one that holds the entry, and those above it.
            for l in level..3 {
                let table = virt >> (21 + 9 * l);
                count += u64::from(last[l as usize] != table);
                last[l as usize] = table;
            }
        }
        count
    }

    /// [`PageTable::for_each_held`] of what the list holds.
    pub fn for_each_held<F: EntryFormat, A: Frames>(
        &self,
        mem: &impl PhysicalMemory,
        frames: &mut A,
        f: &mut impl FnMut(&mut A, u64, PageSize, bool),
    ) {
        for (_, level, entry) in self.entries() {
            held::<F, A>(mem, frames, f, entry, level, false);
        }
    }

    /// Drops every reference the list holds, as destroying the parked
    /// hierarchy would have (a parked cell that ends): frames and tables
    /// no other holder has are freed. Allocates nothing.
    pub fn release<F: EntryFormat>(self, mem: &mut impl PhysicalMemory, frames: &mut impl Frames) {
        for (_, level, entry) in self.entries() {
            drop_entry::<F>(mem, frames, entry, level);
        }
    }

    /// Builds the user half again under a new root, with the kernel half
    /// of `kernel` (as [`PageTable::fork_lower_half`] keeps it): own
    /// tables on the path to each entry, each entry written back as it
    /// was. On failure every frame taken is returned and the list is
    /// given back unchanged.
    pub fn unpark<F: EntryFormat>(
        self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        kernel: &PageTable<F>,
    ) -> Result<PageTable<F>, (Self, MapError)> {
        let Some(root) = frames.alloc() else {
            return Err((self, MapError::OutOfFrames));
        };
        mem.zero_frame(root);
        let pt = PageTable::<F>::from_root(root);
        pt.share_upper_half(mem, kernel);
        let built = self.entries().try_for_each(|(virt, level, entry)| {
            install::<F>(mem, frames, root, virt, level, entry)
        });
        match built {
            Ok(()) => Ok(pt),
            Err(e) => {
                free_own_tables::<F>(mem, frames, root, 3, ENTRIES / 2);
                frames.free(root, PageSize::Small);
                Err((self, e))
            }
        }
    }
}

/// Writes `entry` at `virt` in a table of `level`, making own tables on
/// the way down from `root`.
fn install<F: EntryFormat>(
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    root: u64,
    virt: u64,
    level: u32,
    entry: u64,
) -> Result<(), MapError> {
    let mut table = root;
    for l in (level + 1..=3).rev() {
        let slot = table + index(virt, l) * 8;
        let e = mem.read_u64(slot);
        table = if F::is_valid(e) {
            F::address(e)
        } else {
            let new = frames.alloc().ok_or(MapError::OutOfFrames)?;
            mem.zero_frame(new);
            mem.write_u64(slot, F::with_table_writable(F::table(new), true));
            new
        };
    }
    mem.write_u64(table + index(virt, level) * 8, entry);
    Ok(())
}

/// Frees the own tables below `table` (at `level`, its first `entries`
/// entries), those reached through writable table entries, leaving every
/// other entry's reference alone: what an unpark that failed made.
fn free_own_tables<F: EntryFormat>(
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    table: u64,
    level: u32,
    entries: u64,
) {
    for i in 0..entries {
        let e = mem.read_u64(table + i * 8);
        if F::is_valid(e) && !F::is_leaf(e, level) && F::table_writable(e) {
            free_own_tables::<F>(mem, frames, F::address(e), level - 1, ENTRIES);
            frames.free(F::address(e), PageSize::Small);
        }
    }
}

impl<F: EntryFormat> PageTable<F> {
    /// Parks the user half (design D3 of `park-idle-cells`): every leaf,
    /// and every entry of a table this hierarchy may not write through,
    /// goes into the list with its reference; the hierarchy's own tables
    /// and its root are freed. The caller makes sure no CPU runs these
    /// tables or holds their translations. Only the list is allocated;
    /// without memory for it nothing changes.
    pub fn park(
        self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> Result<Parked, (Self, MapError)> {
        fn count<F: EntryFormat>(
            mem: &impl PhysicalMemory,
            table: u64,
            level: u32,
            entries: u64,
        ) -> usize {
            (0..entries)
                .map(|i| mem.read_u64(table + i * 8))
                .filter(|&e| F::is_valid(e))
                .map(|e| match !F::is_leaf(e, level) && F::table_writable(e) {
                    true => count::<F>(mem, F::address(e), level - 1, ENTRIES),
                    false => 1,
                })
                .sum()
        }
        #[allow(clippy::too_many_arguments)]
        fn walk<F: EntryFormat>(
            mem: &mut impl PhysicalMemory,
            frames: &mut impl Frames,
            out: &mut Vec<(u64, u64)>,
            table: u64,
            level: u32,
            base: u64,
            entries: u64,
        ) {
            let size = FRAME_SIZE << (9 * level);
            // Most entries are empty: four at a time.
            for first in (0..entries).step_by(4) {
                let four = [0, 1, 2, 3].map(|j| mem.read_u64(table + (first + j) * 8));
                if four[0] | four[1] | four[2] | four[3] == 0 {
                    continue;
                }
                for (i, e) in (first..).zip(four) {
                    if !F::is_valid(e) {
                        continue;
                    }
                    let virt = base + i * size;
                    if !F::is_leaf(e, level) && F::table_writable(e) {
                        walk::<F>(mem, frames, out, F::address(e), level - 1, virt, ENTRIES);
                        frames.free(F::address(e), PageSize::Small);
                    } else {
                        out.push((virt | u64::from(level), e));
                    }
                }
            }
        }
        let mut out = Vec::new();
        if out
            .try_reserve_exact(count::<F>(mem, self.root(), 3, ENTRIES / 2))
            .is_err()
        {
            return Err((self, MapError::OutOfFrames));
        }
        walk::<F>(mem, frames, &mut out, self.root(), 3, 0, ENTRIES / 2);
        frames.free(self.root(), PageSize::Small);
        Ok(Parked { entries: out })
    }
}
