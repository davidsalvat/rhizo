//! Which cell counts a block of file data (change `count-written-blocks`):
//! each block bears the account that does, so that a copy of a cell counts
//! the blocks it writes, once each, and none of those it got.

use super::*;
use core::sync::atomic::{AtomicU64, Ordering};

/// Who counts a block: a cell's files, and those of its copies that count
/// what it counts. No number is given twice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Account(u64);

impl Account {
    /// Of a block no cell counts.
    pub(crate) const NONE: Self = Self(0);

    pub(crate) fn new() -> Self {
        static LAST: AtomicU64 = AtomicU64::new(1);
        Self(LAST.fetch_add(1, Ordering::Relaxed))
    }
}

/// The data of a block and who counts it. The data lives apart (a `Box`), so
/// it fills exactly one page of the kernel heap, and the rest takes the
/// smallest piece of that heap, as without the account.
#[derive(Debug, Clone)]
pub(crate) struct Content {
    data: Box<Block>,
    account: Account,
}

const _: () = assert!(size_of::<Content>() + 2 * size_of::<usize>() <= 32);

impl Content {
    pub(crate) fn new(data: Block, account: Account) -> Shared {
        let data = Box::new(data);
        Arc::new(Self { data, account })
    }

    pub(crate) fn account(&self) -> Account {
        self.account
    }

    /// Becomes what `other` is, in the memory it has.
    pub(crate) fn copy_from(&mut self, other: &Self) {
        *self.data = *other.data;
        self.account = other.account;
    }
}

impl Changing {
    /// A block of zeros that `account` counts.
    #[inline]
    pub(crate) fn fresh(&mut self, account: Account) -> Shared {
        match self.spare.take() {
            Some(mut spare) => {
                let content = Arc::get_mut(&mut spare).expect("held by nobody else");
                content.account = account;
                spare
            }
            None => Content::new([0; BLOCK], account),
        }
    }
}

impl core::ops::Deref for Content {
    type Target = Block;
    #[inline(always)]
    fn deref(&self) -> &Block {
        &self.data
    }
}

impl core::ops::DerefMut for Content {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Block {
        &mut self.data
    }
}

/// Blocks and holes of files: what [`File::held`] finds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Sum {
    /// Blocks the account asked about counts.
    pub(crate) blocks: u64,
    /// Those another one counts, or none.
    pub(crate) apart: u64,
    /// Slots of the block lists without a block.
    pub(crate) holes: u64,
}

impl core::ops::AddAssign for Sum {
    fn add_assign(&mut self, more: Self) {
        self.blocks += more.blocks;
        self.holes += more.holes;
        self.apart += more.apart;
    }
}

/// `block` to change, from now on counted by `account`, which did not: a copy
/// if others hold it.
pub(crate) fn take_over(block: &mut Shared, account: Account, changing: &mut Changing) {
    to_change(block, changing);
    // Nobody else has it now.
    Arc::make_mut(block).account = account;
}

impl Tables {
    /// Takes the files `sum` is of into the tables.
    pub(crate) fn take_in(&mut self, sum: Sum) {
        self.used += sum.blocks;
        self.holes += sum.holes;
        self.apart += sum.apart;
    }

    /// Lets go of the files `sum` is of.
    pub(crate) fn let_go(&mut self, sum: Sum) {
        self.used -= sum.blocks;
        self.apart -= sum.apart;
        self.drop_holes(sum.holes);
    }

    /// `holes` fewer: those the cell counts go first.
    #[inline(always)]
    pub(crate) fn drop_holes(&mut self, holes: u64) {
        let counted = holes.min(self.holes);
        self.holes -= counted;
        self.gaps -= holes - counted;
    }

    /// The cell counts `blocks` of those it did not.
    #[inline(always)]
    pub(crate) fn take_blocks(&mut self, blocks: u64) {
        self.apart -= blocks;
        self.used += blocks;
    }

    /// From now on the cell counts none of the blocks it has, until it writes
    /// to them.
    pub(crate) fn count_none(&mut self) {
        self.account = Account::new();
        self.apart += core::mem::take(&mut self.used);
        self.gaps += core::mem::take(&mut self.holes);
    }

    /// Bytes of the blocks and the holes the cell counts.
    #[inline(always)]
    pub(crate) fn blocks_charged(&self) -> u64 {
        self.used * BLOCK as u64 + (self.used + self.holes) * SLOT_COST
    }

    fn held_blocks(&self) -> u64 {
        self.used + self.apart
    }

    /// [`charged`](Self::charged) and the blocks and holes others count.
    pub fn holds(&self) -> u64 {
        match self.views {
            None => self.holds_apart(),
            Some(_) => {
                self.holds_apart() + self.owned_volumes(Tables::holds) + self.volume_locks_charged()
            }
        }
    }

    /// [`holds`](Self::holds) without its volumes', which takes no lock.
    pub fn holds_apart(&self) -> u64 {
        self.charged_apart() + self.apart * BLOCK_COST + self.gaps * SLOT_COST
    }
}

impl Fs {
    /// The cell was given these files, which count for nobody: it counts the
    /// blocks it writes. A copy does so already.
    pub fn count_what_it_writes(&mut self) {
        if !self.is_shared() && self.used + self.holes > 0 {
            self.count_none();
        }
    }

    /// Blocks of file data the cell counts, without its volumes'.
    pub fn blocks(&self) -> u64 {
        match self.counts() {
            true => self.tables.blocks(),
            false => 0,
        }
    }

    /// [`Tables::charged`]; of a copy that has no tables of its own yet, what
    /// it will be then.
    pub fn charged(&self) -> u64 {
        let all = self.tables.charged();
        if !self.is_copy() {
            return all;
        }
        let blocks = match self.counts() {
            true => 0,
            false => self.tables.blocks_charged(),
        };
        let volumes = self.tables.alone_volumes().map(Volume::blocks_charged);
        all - blocks - volumes.sum::<u64>()
    }

    /// The blocks [`uncounted_data`](Self::uncounted_data) notes at most;
    /// `None` if the cell counts all it has, and there is nothing to note.
    #[inline]
    pub fn blocks_to_note(&self) -> Option<u64> {
        let t = &self.tables;
        let (blocks, holes) = match self.counts() {
            true => (t.apart, t.gaps),
            false => (t.apart + t.used, t.gaps + t.holes),
        };
        // What its volumes have not counted, only the look at each block says.
        let volumes = t.owned_volumes(Tables::held_blocks);
        match blocks + holes + volumes {
            0 => None,
            _ => Some(t.held_blocks() + volumes),
        }
    }

    /// What the cell has not counted of `most` blocks, for its files once
    /// decoded. Takes [`Uncounted::room`] once: a volume others wrote to since
    /// they were looked at may have more, which are not noted.
    pub fn uncounted_data(&self, most: u64) -> Box<Uncounted> {
        let t = &self.tables;
        let holes = t.gaps + if self.counts() { 0 } else { t.holes };
        let (mut blocks, mut n) = (Vec::with_capacity(most.div_ceil(64) as usize), 0);
        t.encoded_files(&mut |file, account| {
            for block in file.blocks.iter().flatten() {
                if n as u64 == most {
                    return;
                }
                if n % 64 == 0 {
                    blocks.push(0);
                }
                let apart = !self.counts() || account != Some(block.account);
                blocks[n / 64] |= u64::from(apart) << (n % 64);
                n += 1;
            }
        });
        Box::new(Uncounted { blocks, holes })
    }

    /// Files just decoded do not count what `uncounted` says, as before they
    /// were encoded.
    pub fn set_uncounted_data(&mut self, uncounted: &Uncounted) {
        if self.is_shared() {
            return;
        }
        let t = &mut **self;
        t.gaps = uncounted.holes.min(t.holes);
        t.holes -= t.gaps;
        let mut bits =
            (uncounted.blocks.iter()).flat_map(|w| (0..64).map(move |i| w >> i & 1 != 0));
        for record in t.inodes.iter_mut().flatten() {
            let Node::File(f) = &record.node else {
                continue;
            };
            let held = f.held(t.account);
            // One it shares with the files cells start with it does not count.
            let Some(Node::File(f)) = Arc::get_mut(record).map(|r| &mut r.node) else {
                bits.by_ref()
                    .take((held.blocks + held.apart) as usize)
                    .for_each(drop);
                continue;
            };
            for block in f.blocks.iter_mut().flatten() {
                if bits.next() == Some(true)
                    && let Some(block) = Arc::get_mut(block)
                {
                    block.account = Account::NONE;
                    f.by = Account::NONE;
                    t.apart += 1;
                    t.used -= 1;
                }
            }
        }
    }
}

/// What of its file data a suspended cell has not counted: the bytes of its
/// files do not say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Uncounted {
    /// A bit for each block, in the order of the encoding.
    blocks: Vec<u64>,
    holes: u64,
}

impl Uncounted {
    /// The bytes a note of `most` blocks takes.
    pub fn room(most: u64) -> u64 {
        most.div_ceil(64) * 8 + size_of::<Self>() as u64
    }

    /// The bytes this one takes.
    pub fn bytes(&self) -> u64 {
        Self::room(self.blocks.capacity() as u64 * 64)
    }
}
