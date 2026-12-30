//! What a change of a crew's files sets aside, so that no file block is
//! allocated or freed while the crew's lock is held (design D5 of
//! `add-cell-processes`). A cell of one process sets nothing aside.

use super::*;

/// Blocks to use, allocated before the lock was taken, and what the change
/// let go of, freed after it.
#[derive(Debug, Default)]
pub(super) struct Aside {
    pub(super) spare: Vec<Shared>,
    /// While the change is to a volume: whether the cell owns it. The cell
    /// counts what is let go of its own files and of the volumes it owns
    /// ([`Tables::kept`]), and what is copied of its own files only
    /// ([`Tables::copied`]).
    pub(super) volume: Option<bool>,
    /// Those it copied, each with whether the cell counts it.
    old: Vec<(Shared, bool)>,
    blocks: Vec<(Shared, bool)>,
    /// Each with whose blocks of it the cell counts.
    records: Vec<(Arc<Inode>, Option<Account>)>,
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
    /// Whether the cell counts what is let go of now.
    fn counts(&self) -> bool {
        self.volume != Some(false)
    }

    /// Lets go of `block`, which these tables count if `counted`; whether
    /// others still hold it, which one put aside tells later
    /// ([`let_go`](Self::let_go)).
    #[inline]
    pub(super) fn block(aside: &mut Option<Box<Self>>, block: Shared, counted: bool) -> bool {
        match aside {
            None => leave(block),
            Some(aside) => {
                let one = (block, counted && aside.counts());
                put(&mut aside.blocks, one).is_some_and(|b| leave(b.0))
            }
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
            Some(aside) => {
                let one = (record, aside.counts().then_some(account));
                put(&mut aside.records, one).map_or(0, |r| leave_record(r.0, account))
            }
        }
    }

    /// Frees all that is here, without the lock; how many blocks the cell
    /// counts and others still hold, of those let go of and of those copied.
    pub(super) fn let_go(&mut self) -> (u64, u64) {
        let leave = |(b, counted): (Shared, bool)| u64::from(leave(b) && counted);
        self.spare.clear();
        let blocks = self.blocks.drain(..).map(leave);
        let records = (self.records.drain(..))
            .filter_map(|(r, account)| account.map(|account| leave_record(r, account)));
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
                let ours = |b: &Shared| b.account() == self.account && aside.volume.is_none();
                aside.old.extend(changing.old.map(|b| {
                    let counted = ours(&b);
                    (b, counted)
                }));
            }
        }
    }
}
