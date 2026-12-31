//! What the tables of a cell hold, its limits, and the inodes and descriptors they hand out.

use super::*;

/// What a cell's files hold and what became of it, as counted against its
/// memory.
#[derive(Debug, Clone, Copy)]
pub struct Sums {
    /// [`Tables::charged`].
    pub charged: u64,
    /// [`Tables::names`], which `charged` has too.
    pub names: u64,
    /// [`Tables::kept`].
    pub kept: u64,
    /// [`Tables::socket_count`].
    pub sockets: u64,
    /// [`Tables::pipe_count`].
    pub pipes: u64,
}

impl Tables {
    #[inline(always)]
    pub(crate) fn sums(&self) -> Sums {
        Sums {
            charged: self.charged(),
            names: self.names(),
            kept: self.kept(),
            sockets: self.socket_count().into(),
            pipes: self.pipe_count().into(),
        }
    }

    /// Sets the cell's quotas on descriptors (`EMFILE` past it, capped at
    /// [`FD_MAX`]) and sockets (`ENFILE` past it). Descriptors already open
    /// stay open. Not encoded: the kernel sets them from the cell's quota.
    pub fn set_limits(&mut self, files: usize, sockets: usize) {
        self.own.fd_limit = files.min(FD_MAX) as u32;
        self.socket_limit = sockets;
    }

    /// The limits [`set_limits`](Self::set_limits) set: descriptors and
    /// sockets ([`FD_MAX`] and [`SOCKETS_DEFAULT`] until set).
    pub fn limits(&self) -> (usize, usize) {
        (self.own.fd_limit as usize, self.socket_limit)
    }

    pub(super) fn inode(&self, ino: Ino) -> &Inode {
        match self.inodes.get(ino as usize) {
            Some(slot) => slot.as_deref(),
            None => dev::inode(ino),
        }
        .expect("inode numbers in use are valid")
    }

    pub(super) fn inode_mut(&mut self, ino: Ino) -> &mut Inode {
        Arc::make_mut(
            self.inodes[ino as usize]
                .as_mut()
                .expect("inode numbers in use are valid"),
        )
    }

    pub(super) fn alloc_inode(&mut self, inode: Inode) -> Result<Ino> {
        let inode = Some(Arc::new(inode));
        if let Some(disk) = self.disk_mut() {
            let ino = disk.new_number().ok_or(Error::NoSpace)?;
            if self.inodes.len() <= ino as usize {
                self.inodes.push(None);
            }
            self.inodes[ino as usize] = inode;
            return Ok(ino);
        }
        let free = self.inodes[self.full..].iter().position(Option::is_none);
        self.full = free.map_or(self.inodes.len(), |i| self.full + i);
        match self.inodes.get_mut(self.full) {
            Some(slot) => {
                *slot = inode;
                self.is_new(copies::Held::Inode(self.full as Ino));
            }
            None if self.full >= INODES_MAX => return Err(Error::NoSpace),
            None => self.inodes.push(inode),
        }
        self.full += 1;
        Ok((self.full - 1) as Ino)
    }

    /// Empties slot `ino`, for the next inode made.
    pub(super) fn empty(&mut self, ino: Ino) -> Option<Arc<Inode>> {
        self.full = self.full.min(ino as usize);
        self.inodes[ino as usize].take()
    }

    /// Frees `ino` if no name and no open description refers to it.
    pub(super) fn maybe_free(&mut self, ino: Ino) {
        if self.inode(ino).links == 0 && !self.is_open(ino) {
            self.free_inode(ino);
        }
    }

    /// Whether a description is open on inode `ino`, or it is the program's
    /// file, held as if one were.
    pub(super) fn is_open(&self, ino: Ino) -> bool {
        self.own.program == Some(ino) || self.has_open(ino)
    }

    /// Whether a description is open on inode `ino`.
    pub(super) fn has_open(&self, ino: Ino) -> bool {
        match &self.opened {
            Some(opened) => opened.on.get(ino as usize).is_some_and(|&n| n > 0),
            None => (self.descs.iter().flatten()).any(|d| d.target == Target::Inode(ino)),
        }
    }

    /// Frees inode `ino`, which nothing names or has open.
    pub(super) fn free_inode(&mut self, ino: Ino) {
        if self.disk().is_some() {
            self.free_stored(ino);
        }
        self.drop_record(ino);
    }

    /// Drops the record of `ino`, whose blocks are no longer held.
    #[inline(always)]
    pub(super) fn drop_record(&mut self, ino: Ino) {
        let Some(record) = self.empty(ino) else {
            return;
        };
        if let Node::File(f) = &record.node {
            self.let_go(f.held(self.account));
        }
        self.targets -= links::target_of(&record.node);
        self.kept += Aside::record(&mut self.own.aside, record, self.account);
    }

    /// Whether the record of inode `ino` stays once its name is gone: it is
    /// open, or a volume's disk has it.
    pub(super) fn stays(&self, ino: Ino) -> bool {
        self.is_open(ino) || self.disk().is_some()
    }

    /// Inode `ino` lost its name; `stays` as [`stays`](Self::stays) said.
    /// A record that goes is not changed first, which would copy one other
    /// cells share.
    pub(super) fn unnamed(&mut self, ino: Ino, stays: bool) {
        if !stays {
            return self.free_inode(ino);
        }
        let inode = self.inode_mut(ino);
        inode.links -= 1;
        if let Node::Dir { parent, .. } = &mut inode.node {
            // A removed directory still open lists nothing; `..` is itself.
            *parent = ino;
        }
        self.maybe_free(ino);
    }

    /// Kernel memory these tables hold for the cell, counted against its
    /// memory (design D4 of `add-cell-hierarchy`): the file blocks it counts
    /// (module `counted`), shared ones included, their files' block lists, its
    /// names, its links' targets, its `epoll` interests, and its places in the
    /// directories it reads. The volumes of its live views it owns count too
    /// (design D11), and views of others' files do not.
    pub fn charged(&self) -> u64 {
        let own = self.charged_apart();
        match self.views {
            None => own,
            Some(_) => own + self.volumes_charged() + self.volume_locks_charged(),
        }
    }

    /// [`charged`](Self::charged) without its volumes', which takes no lock.
    pub fn charged_apart(&self) -> u64 {
        self.blocks_charged()
            + self.names
            + self.targets
            + self.interests * INTEREST_COST
            + self.place_bytes
            + self.locks_charged()
    }

    /// Bytes its names and its links' targets take, of what
    /// [`charged`](Self::charged) says.
    pub fn names(&self) -> u64 {
        self.names + self.targets
    }

    /// Blocks of file data the cell counts, without its volumes', shared ones
    /// included.
    pub fn blocks(&self) -> u64 {
        self.used
    }

    /// Descriptors open.
    pub fn descriptor_count(&self) -> usize {
        self.own.fds.iter().flatten().count()
    }

    /// Bytes of file data these tables dropped so far whose memory nobody
    /// got back: other files, a fork's or a view's, held it (change
    /// `finite-default-limits`), and its own volumes'. Not of blocks it did
    /// not count. Only grows.
    pub fn kept(&self) -> u64 {
        let own = self.kept * BLOCK as u64;
        match self.views {
            None => own,
            Some(_) => own + self.owned_volumes(Tables::kept),
        }
    }

    /// Blocks of file data copied so far for a write while others held the
    /// old one, and still did once it was let go. Not those of volumes, nor
    /// of blocks it did not count.
    /// Only grows.
    pub fn copied(&self) -> u64 {
        self.copied
    }

    /// Open socket descriptions: each holds a socket of the kernel, which
    /// the kernel counts against the cell's memory.
    pub fn socket_count(&self) -> u32 {
        self.socket_descs
    }

    /// Pipes: each holds up to [`PIPE_CAP`] bytes of the kernel's memory,
    /// which the kernel counts against the cell's memory (design D2 of
    /// `meter-unmetered-memory`).
    pub fn pipe_count(&self) -> u32 {
        self.pipes
    }
}

/// Blocks of the file of `record`, if it is one, that `account` counts and
/// others hold too: more than they will if they let go meanwhile.
pub(super) fn held_by_others(record: &Arc<Inode>, account: Account) -> u64 {
    match &record.node {
        Node::File(f) if Arc::strong_count(record) > 1 => {
            let held = f.held(account);
            held.blocks
        }
        Node::File(f) => (f.blocks.iter().flatten())
            .filter(|b| b.account() == account && held_elsewhere(b))
            .count() as u64,
        _ => 0,
    }
}
