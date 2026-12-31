//! What a change of a crew's files sets aside, so that no file block is
//! allocated or freed while the crew's lock is held (design D5 of
//! `add-cell-processes`). A cell of one process sets nothing aside.

use super::*;

/// Blocks to use, allocated before the lock was taken, and what the change
/// let go of, freed after it.
#[derive(Debug, Default)]
pub(super) struct Aside {
    pub(super) spare: Vec<Shared>,
    /// Those it copied.
    old: Vec<Shared>,
    blocks: Vec<Shared>,
    records: Vec<Arc<Inode>>,
    files: Vec<view::ViewFd>,
}

/// Another process's is its own.
impl Clone for Aside {
    fn clone(&self) -> Self {
        Self::default()
    }
}

pub(super) fn empty_block() -> Shared {
    Content::new([0; BLOCK], Account::NONE)
}

/// Puts `one` in `list`; `one` again without memory for its place. Out of
/// line: most cells are no crew.
#[cold]
#[inline(never)]
fn put<T>(list: &mut Vec<T>, one: T) -> Option<T> {
    if list.try_reserve(1).is_err() {
        return Some(one);
    }
    list.push(one);
    None
}

impl Aside {
    /// Lets go of `block`; whether others still hold it, which one put aside
    /// tells later ([`let_go`](Self::let_go)).
    #[inline]
    pub(super) fn block(aside: &mut Option<Box<Self>>, block: Shared) -> bool {
        match aside {
            None => leave(block),
            Some(aside) => put(&mut aside.blocks, block).is_some_and(leave),
        }
    }

    /// Lets go of `record`; how many of its blocks others still hold, of
    /// those `account` counts, likewise.
    #[inline]
    pub(super) fn record(
        aside: &mut Option<Box<Self>>,
        record: Arc<Inode>,
        account: Account,
    ) -> u64 {
        match aside {
            None => leave_record(record, account),
            Some(aside) => put(&mut aside.records, record).map_or(0, |r| leave_record(r, account)),
        }
    }

    /// Closes `file`, if there is one.
    #[inline]
    pub(super) fn file(aside: &mut Option<Box<Self>>, file: Option<view::ViewFd>) {
        match (aside, file) {
            (Some(aside), Some(file)) => drop(put(&mut aside.files, file)),
            (_, file) => drop(file),
        }
    }

    /// Frees all that is here, without the lock; how many blocks `account`
    /// counts and others still hold, of those let go of and of those copied.
    pub(super) fn let_go(&mut self, account: Account) -> (u64, u64) {
        let leave = |b: Shared| u64::from(b.account() == account) & u64::from(leave(b));
        self.spare.clear();
        self.files.clear();
        let blocks = self.blocks.drain(..).map(leave);
        let records = (self.records.drain(..)).map(|r| leave_record(r, account));
        let kept = blocks.sum::<u64>() + records.sum::<u64>();
        let old = self.old.drain(..).map(leave);
        (kept, old.sum())
    }
}

impl Tables {
    /// For a change of a block: the one set aside for it, if one was.
    #[inline]
    pub(super) fn changing(&mut self) -> Changing {
        Changing {
            spare: self.own.aside.as_mut().and_then(|a| a.spare.pop()),
            old: None,
        }
    }

    /// The change was made, or not: counts the block it copied, if the cell
    /// counted that and others still hold it.
    #[inline]
    pub(super) fn changed_block(&mut self, changing: Changing) {
        match &mut self.own.aside {
            None => {
                let ours = |b: &Shared| b.account() == self.account;
                let kept = changing.old.filter(ours).is_some_and(leave);
                self.copied += u64::from(kept);
            }
            Some(aside) => {
                aside.spare.extend(changing.spare);
                aside.old.extend(changing.old);
            }
        }
    }
}
