//! What a cell that goes to another domain copies of its files (change
//! `copy-files-on-move`): what it shares with other cells, a record or a
//! block at a time, so that who copies can stop in between.

use super::*;

/// How far the copies of a cell's files are.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Leaving {
    /// The next inode, and past the last one the next object.
    at: usize,
    /// The next block of that inode, whose record is the cell's own.
    block: usize,
}

/// What [`Fs::next_shared`] found others hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// A record, for [`Tables::own_record`].
    Record,
    /// A block of a file, for [`Tables::own_block`].
    Block,
}

/// The files of templates, there or [ended](HeldFiles): what a cell shares
/// with one stays shared until the last cell lets go of it, so no cell has to
/// copy it. What is not found here is copied: of a template that ended before
/// anything left its domain, nothing is held.
#[derive(Debug)]
pub struct Templates<'a> {
    pub there: Vec<&'a Fs>,
    pub ended: &'a [HeldFiles],
}

impl Leaving {
    /// The next block of the inode it is at.
    pub fn block(&self) -> usize {
        self.block
    }
}

impl Templates<'_> {
    /// The records each has of inode `ino`: a copy's files keep their
    /// numbers.
    fn records(&self, ino: usize) -> impl Iterator<Item = &Arc<Inode>> {
        let there = self.there.iter().filter_map(move |fs| fs.inodes.get(ino));
        let ended = self.ended.iter().filter_map(move |held| held.record(ino));
        there.flatten().chain(ended)
    }

    fn have_record(&self, ino: usize, record: &Arc<Inode>) -> bool {
        matches!(record.node, Node::File(_)) && self.records(ino).any(|r| Arc::ptr_eq(r, record))
    }

    fn have_block(&self, ino: usize, b: usize, block: &Shared) -> bool {
        self.records(ino).any(|r| match &r.node {
            Node::File(f) => matches!(f.blocks.get(b), Some(Some(t)) if Arc::ptr_eq(t, block)),
            _ => false,
        })
    }
}

impl Fs {
    /// Goes on from `at` to what the cell is to copy next before it leaves
    /// its domain, its tables being its own; `None` if nothing is left. Not
    /// what `templates` hold, nor public files.
    pub fn next_shared(&self, at: &mut Leaving, templates: &Templates<'_>) -> Option<Next> {
        while let Some(slot) = self.inodes.get(at.at) {
            if let Some(record) = slot
                && !matches!(&record.node, Node::File(f) if f.public)
                && !templates.have_record(at.at, record)
            {
                if copies::is_held(record) {
                    return Some(Next::Record);
                }
                if let Node::File(f) = &record.node {
                    while let Some(slot) = f.blocks.get(at.block) {
                        if let Some(block) = slot
                            && held_elsewhere(block)
                            && !templates.have_block(at.at, at.block, block)
                        {
                            return Some(Next::Block);
                        }
                        at.block += 1;
                    }
                }
            }
            (at.at, at.block) = (at.at + 1, 0);
        }
        while let Some(slot) = self.objects.get(at.at - self.inodes.len()) {
            if slot.as_ref().is_some_and(copies::is_held) {
                return Some(Next::Record);
            }
            at.at += 1;
        }
        None
    }
}

impl Tables {
    /// The bytes of inherited names the cell has not counted, which count
    /// from now on: no copy of a record asks for them then.
    #[must_use = "bytes to count"]
    pub fn count_inherited(&mut self) -> u64 {
        core::mem::take(&mut self.owed)
    }

    /// Makes the record at `at` the cell's own, if there is room for it as
    /// for a change of it.
    pub fn own_record(&mut self, at: &Leaving) -> Result<()> {
        match at.at.checked_sub(self.inodes.len()) {
            None => {
                self.may_change(&[at.at as Ino])?;
                self.inode_mut(at.at as Ino);
            }
            Some(i) => {
                self.may_change_object(i as u32)?;
                self.object_mut(i as u32);
            }
        }
        Ok(())
    }

    /// Copies the block at `at`, for which the caller holds a [`BLOCK`];
    /// `false` if others let go of it meanwhile.
    pub fn own_block(&mut self, at: &Leaving) -> bool {
        let mut copied = 0;
        if let Node::File(f) = &mut self.inode_mut(at.at as Ino).node
            && let Some(Some(block)) = f.blocks.get_mut(at.block)
        {
            to_change(block, &mut copied);
        }
        self.copied += copied;
        copied > 0
    }
}
