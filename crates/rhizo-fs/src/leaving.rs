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
    /// Bytes of the names in the directories it left to templates.
    names: u64,
}

/// What [`Fs::next_shared`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// A record others hold, for [`Tables::own_record`].
    Record,
    /// A block of a file others hold, for [`Tables::own_block`]; whether the
    /// cell counts it.
    Block(bool),
    /// Nothing among as many as one call looks at: ask again.
    More,
}

/// How many records and blocks one call of [`Fs::next_shared`] looks at,
/// those of the templates it compares them with too.
pub(crate) const LOOKS: usize = 64;

/// The files of templates, there or [ended](HeldFiles): what a cell shares
/// with one stays shared until the last cell lets go of it, so no cell has to
/// copy it. What is not found here is copied: of a template that ended before
/// anything left its domain, nothing is held.
#[derive(Debug)]
pub struct Templates<'a> {
    there: Vec<&'a Fs>,
    ended: &'a [HeldFiles],
    /// The file its [`records`](Self::records) are of.
    file: Option<usize>,
    /// What each template that has a file of that number has there.
    records: Vec<&'a Arc<Inode>>,
}

impl Leaving {
    /// The next block of the inode it is at.
    pub fn block(&self) -> usize {
        self.block
    }
}

impl<'a> Templates<'a> {
    pub fn new(there: Vec<&'a Fs>, ended: &'a [HeldFiles]) -> Self {
        Self {
            there,
            ended,
            file: None,
            records: Vec::new(),
        }
    }

    /// Whether one has all of `fs`: a copy that changed nothing. Not one with
    /// views, whose tables are not held once it ends.
    pub fn have_all(&self, fs: &Fs) -> bool {
        let there = self.there.iter().map(|t| &t.tables);
        let ended = self.ended.iter().filter_map(|held| held.tables.as_ref());
        fs.views.is_none() && there.chain(ended).any(|t| Arc::ptr_eq(t, &fs.tables))
    }

    /// Looks up the records of inode `ino`, once while its blocks are gone
    /// over: a copy's files keep their numbers. Returns how many templates it
    /// asked.
    fn turn_to(&mut self, ino: usize) -> usize {
        if self.file == Some(ino) {
            return 0;
        }
        self.file = Some(ino);
        self.records.clear();
        let there = (self.there.iter()).filter_map(|fs| fs.inodes.get(ino)?.as_ref());
        let ended = self.ended.iter().filter_map(|held| held.record(ino));
        self.records.extend(there.chain(ended));
        self.there.len() + self.ended.len()
    }

    fn have_record(&self, record: &Arc<Inode>) -> bool {
        self.records.iter().any(|r| Arc::ptr_eq(r, record))
    }

    fn have_object(&self, i: usize, object: &Arc<io::Object>) -> bool {
        let there = (self.there.iter()).filter_map(|fs| fs.objects.get(i)?.as_ref());
        let ended = self.ended.iter().filter_map(|held| held.object(i));
        there.chain(ended).any(|o| Arc::ptr_eq(o, object))
    }

    fn have_block(&self, b: usize, block: &Shared) -> bool {
        self.records.iter().any(|r| match &r.node {
            Node::File(f) => matches!(f.blocks.get(b), Some(Some(t)) if Arc::ptr_eq(t, block)),
            _ => false,
        })
    }
}

impl Fs {
    /// Goes on from `at` to what the cell is to copy next before it leaves
    /// its domain, its tables being its own; `None` if nothing is left. Not
    /// what `templates` hold, nor public files. It looks at about [`LOOKS`],
    /// and at one at least, so that who copies can stop where there is little
    /// to copy.
    pub fn next_shared(&self, at: &mut Leaving, templates: &mut Templates<'_>) -> Option<Next> {
        let mut looks = 0;
        while let Some(slot) = self.inodes.get(at.at) {
            looks += 1;
            if let Some(record) = slot
                && let Some(found) = shared_of(record, self.account, at, templates, &mut looks)
            {
                return Some(found);
            }
            (at.at, at.block) = (at.at + 1, 0);
            if looks >= LOOKS {
                return Some(Next::More);
            }
        }
        while let Some(slot) = self.objects.get(at.at - self.inodes.len()) {
            if let Some(object) = slot
                && copies::is_held(object)
            {
                if !templates.have_object(at.at - self.inodes.len(), object) {
                    return Some(Next::Record);
                }
                looks += templates.there.len() + templates.ended.len();
            }
            at.at += 1;
            looks += 1;
            if looks >= LOOKS {
                return Some(Next::More);
            }
        }
        None
    }
}

impl Fs {
    /// How many blocks the cell is to copy in all, with `templates` as for
    /// [`next_shared`](Self::next_shared), its tables being its own.
    pub fn blocks_to_copy(&self, templates: &mut Templates<'_>) -> u64 {
        let mut all = 0;
        for (ino, slot) in self.inodes.iter().enumerate() {
            let Some(record) = slot else { continue };
            let Node::File(f) = &record.node else {
                continue;
            };
            templates.turn_to(ino);
            if f.public || templates.have_record(record) {
                continue;
            }
            // Of a record others hold they hold every block.
            let whole = copies::is_held(record);
            let copied = |&(b, slot): &(usize, &Option<Shared>)| {
                slot.as_ref().is_some_and(|block| {
                    (whole || held_elsewhere(block)) && !templates.have_block(b, block)
                })
            };
            all += f.blocks.iter().enumerate().filter(copied).count() as u64;
        }
        all
    }
}

/// [`Fs::next_shared`] in `record`, that of the inode `at` is at.
fn shared_of(
    record: &Arc<Inode>,
    account: Account,
    at: &mut Leaving,
    templates: &mut Templates<'_>,
    looks: &mut usize,
) -> Option<Next> {
    let file = match &record.node {
        Node::File(f) if f.public => return None,
        Node::File(f) => Some(f),
        _ => None,
    };
    *looks += templates.turn_to(at.at);
    if templates.have_record(record) {
        if let Node::Dir { entries, .. } = &record.node {
            at.names += view::names_of(entries);
            *looks += entries.len();
        }
        return None;
    }
    if copies::is_held(record) {
        return Some(Next::Record);
    }
    let file = file?;
    while let Some(slot) = file.blocks.get(at.block) {
        *looks += 1;
        if let Some(block) = slot
            && held_elsewhere(block)
        {
            if !templates.have_block(at.block, block) {
                return Some(Next::Block(block.account() == account));
            }
            *looks += templates.records.len();
        }
        at.block += 1;
        if *looks >= LOOKS {
            return Some(Next::More);
        }
    }
    None
}

impl Tables {
    /// The bytes of inherited names the cell has not counted, which count
    /// once it has gone over all up to `at`. Those of a directory a template
    /// holds do at a change of it, as before.
    #[must_use = "bytes to count"]
    pub fn count_inherited(&mut self, at: &Leaving) -> u64 {
        let left = at.names.min(self.owed);
        core::mem::replace(&mut self.owed, left) - left
    }

    /// Makes the record at `at` the cell's own, if there is room for it as
    /// for a change of it. Its names [count](Self::count_inherited) later.
    pub fn own_record(&mut self, at: &Leaving) -> Result<()> {
        match at.at.checked_sub(self.inodes.len()) {
            None => {
                let owed = core::mem::take(&mut self.owed);
                let may = self.may_change(&[at.at as Ino]);
                self.owed = owed;
                may?;
                self.inode_mut(at.at as Ino);
            }
            Some(i) => {
                self.may_change_object(i as u32)?;
                self.object_mut(i as u32);
            }
        }
        Ok(())
    }

    /// Copies the block at `at`, for which the caller holds a [`BLOCK`], and
    /// counts it if the cell did not; `false` if others let go of it meanwhile.
    pub fn own_block(&mut self, at: &Leaving) -> bool {
        let account = self.account;
        let mut changing = Changing::default();
        if let Node::File(f) = &mut self.inode_mut(at.at as Ino).node
            && let Some(Some(block)) = f.blocks.get_mut(at.block)
        {
            if block.account() != account {
                counted::take_over(block, account, &mut changing);
                f.count_by(account);
                self.take_blocks(1);
                return changing.old.is_some_and(leave);
            }
            to_change(block, &mut changing);
        }
        let before = self.copied;
        self.changed_block(changing);
        self.copied > before
    }
}
