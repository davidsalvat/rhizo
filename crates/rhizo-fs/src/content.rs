//! What files hold: reads, writes, offsets and sizes, and the bytes the host puts in them.

use super::*;

impl Tables {
    pub(super) fn file_of(&self, fd: Fd) -> Result<(Ino, &File, &Desc)> {
        let desc = self.desc(fd)?;
        let Target::Inode(ino) = desc.target else {
            return Err(Error::Invalid);
        };
        match &self.inode(ino).node {
            Node::File(f) => Ok((ino, f, desc)),
            Node::Device(_) => Err(Error::Invalid),
            _ => Err(Error::IsDir),
        }
    }

    /// Where a read on `fd` starts: `offset`, or the description's offset.
    /// Fails for descriptors that cannot be read as a file.
    pub fn read_position(&self, fd: Fd, offset: Option<u64>) -> Result<u64> {
        if self.views.is_some()
            && let Some(file) = self.through(fd)?
        {
            let desc = self.desc(fd)?;
            file.read(|t, fd| t.file(fd).map(|_| ()))?;
            if desc.flags & 3 == 1 {
                return Err(Error::BadFd); // O_WRONLY
            }
            return Ok(offset.unwrap_or(desc.offset));
        }
        let (_, _, desc) = self.file_of(fd)?;
        if desc.flags & 3 == 1 {
            return Err(Error::BadFd); // O_WRONLY
        }
        Ok(offset.unwrap_or(desc.offset))
    }

    /// Where a write on `fd` starts: `offset`, the end with `O_APPEND`, or the
    /// description's offset. Fails for descriptors not open for writing as a
    /// file.
    pub fn write_position(&self, fd: Fd, offset: Option<u64>) -> Result<u64> {
        let through = match self.views {
            Some(_) => self.through(fd)?,
            None => None,
        };
        if self.desc(fd)?.flags & 3 == 0 {
            return Err(Error::BadFd); // O_RDONLY (directories included)
        }
        if let Some(file) = through {
            let desc = self.desc(fd)?;
            let size = file.read(|t, fd| t.file(fd).map(|(_, size)| size))?;
            return Ok(match offset {
                Some(at) => at,
                None if desc.flags & O_APPEND_FLAG != 0 => size,
                None => desc.offset,
            });
        }
        let (_, file, desc) = self.file_of(fd)?;
        Ok(match offset {
            Some(at) => at,
            None if desc.flags & O_APPEND_FLAG != 0 => file.size,
            None => desc.offset,
        })
    }

    /// Moves the offset of `fd`'s description (after a read or write that
    /// passed explicit positions).
    pub fn set_offset(&mut self, fd: Fd, offset: u64) -> Result<()> {
        self.desc_mut(fd)?.offset = offset;
        Ok(())
    }

    /// Hands `drain` the file bytes of `fd` from `at`, at most `len` and
    /// within one block (holes read as zeros); returns how many, 0 at the
    /// end, or `None` if `drain` refused them. The offset does not move.
    pub fn read_with(
        &self,
        fd: Fd,
        at: u64,
        len: usize,
        drain: impl FnOnce(&[u8]) -> bool,
    ) -> Result<Option<usize>> {
        if self.views.is_some()
            && let Some(file) = self.through(fd)?
        {
            if file.stored() {
                return file.with(|t, fd| t.read_stored(fd, at, len, drain));
            }
            return file.read(|t, fd| Ok(t.file_of(fd)?.1.read_with(at, len, drain)));
        }
        let (_, file, _) = self.file_of(fd)?;
        Ok(file.read_with(at, len, drain))
    }

    /// The most a write at byte `at` of file `fd`, within one block, adds
    /// to what the files hold ([`charged`](Self::charged)): nothing in a
    /// block it counts, all of one it has and does not, else a block and the
    /// slots its list grows by. And whether others hold one it counts, which
    /// the write then copies.
    pub fn write_cost(&self, fd: Fd, at: u64) -> (u64, bool) {
        if self.views.is_some()
            && let Ok(Some(file)) = self.through(fd)
        {
            // Data of a volume on disk takes no memory of the cell.
            return match file.stored() {
                true => (0, false),
                false => file.read(|t, fd| t.write_cost(fd, at)),
            };
        }
        // Past the largest file the write fails.
        let b = (at.min(DATA_MAX) / BLOCK as u64) as usize;
        let more = match self.file_of(fd) {
            Ok((ino, file, _)) => match index::get(&file.blocks, b) {
                Some(Some(block)) => return self.change_cost(ino, block),
                // If no hole it counts is left, its slot counts now.
                Some(None) if self.holes == 0 => BLOCK_COST,
                Some(None) => BLOCK as u64,
                None => BLOCK as u64 + (b + 1 - file.blocks.len()) as u64 * SLOT_COST,
            },
            Err(_) => BLOCK as u64,
        };
        (more, false)
    }

    /// Whether anything besides file `ino` holds its `block`.
    #[inline]
    pub(super) fn others_hold(&self, ino: Ino, block: &Shared) -> bool {
        Arc::strong_count(self.record(ino)) > 1 || held_elsewhere(block)
    }

    /// As [`write_cost`](Self::write_cost), of [`truncate`](Self::truncate)
    /// of `fd` to `size`, which clears the end of the last block it leaves.
    pub fn truncate_cost(&self, fd: Fd, size: u64) -> (u64, bool) {
        const NOTHING: (u64, bool) = (0, false);
        if self.views.is_some()
            && let Ok(Some(file)) = self.through(fd)
        {
            return file.read(|t, fd| match t.disk() {
                Some(_) => NOTHING,
                None => t.truncate_cost(fd, size),
            });
        }
        let Ok((ino, file, _)) = self.file_of(fd) else {
            return NOTHING;
        };
        let (b, keep) = ((size / BLOCK as u64) as usize, size as usize % BLOCK);
        match index::get(&file.blocks, b) {
            Some(Some(block)) if keep != 0 && block[keep..].iter().any(|&b| b != 0) => {
                self.change_cost(ino, block)
            }
            _ => NOTHING,
        }
    }

    /// What a change of `block`, of inode `ino`, adds, and whether it copies.
    #[inline(always)]
    fn change_cost(&self, ino: Ino, block: &Shared) -> (u64, bool) {
        match block.account() == self.account {
            true => (0, self.others_hold(ino, block)),
            false => (BLOCK_COST, false),
        }
    }

    /// Hands `fill` the file bytes of `fd` from `at`, at most `len` and
    /// within one block, to overwrite; returns how many, or `None` if `fill`
    /// failed (then the file is as before). The offset does not move.
    pub fn write_with(
        &mut self,
        fd: Fd,
        at: u64,
        len: usize,
        fill: impl FnOnce(&mut [u8]) -> bool,
    ) -> Result<Option<usize>> {
        if self.views.is_some() && self.through(fd)?.is_some() {
            return self.write_through(fd, at, len, fill);
        }
        let (ino, file, _) = self.file_of(fd)?;
        let account = self.account;
        let (b, off) = (at as usize / BLOCK, at as usize % BLOCK);
        let n = (BLOCK - off).min(len);
        let end = at
            .checked_add(n as u64)
            .filter(|&end| end <= DATA_MAX)
            .ok_or(Error::TooBig)?;
        if n == 0 {
            return Ok(Some(0));
        }
        let new = index::get(&file.blocks, b).is_none_or(Option::is_none);
        if new && self.used + self.apart >= DATA_MAX / BLOCK as u64 {
            return Err(Error::NoSpace);
        }
        self.may_grow(ino, b)?;
        let mut changing = self.changing();
        let Node::File(file) = &mut self.inode_mut(ino).node else {
            return Err(Error::IsDir);
        };
        let slots = file.blocks.len();
        if slots <= b {
            file.blocks.resize(b + 1, None);
        }
        let slot = index::get_mut(&mut file.blocks, b).expect("resized to hold it");
        let block = slot.get_or_insert_with(|| changing.fresh(account));
        let mut taken = 0;
        if block.account() != account {
            counted::take_over(block, account, &mut changing);
            taken = 1; // written or not
        }
        let filled = fill(&mut to_change(block, &mut changing)[off..off + n]);
        if new || taken > 0 {
            file.count_by(account);
        }
        if !filled {
            if new {
                // Nothing was written: no block, and no block list past the end.
                // It may have some of the bytes, so it is no spare one.
                changing.old = file.blocks[b].take();
                file.cut(slots, account, &mut None);
            }
            self.changed_block(changing);
            self.take_blocks(taken);
            return Ok(None);
        }
        file.size = file.size.max(end);
        file.public = false;
        self.changed_block(changing);
        self.take_blocks(taken);
        if new {
            self.used += 1;
            // The block fills a hole, or ends the list after new ones.
            self.holes += (b + 1).max(slots) as u64 - slots as u64;
            self.drop_holes(1);
        }
        Ok(Some(n))
    }

    /// `read`/`pread64` into `out`, at `offset` or the description's offset
    /// (which then advances). Returns bytes read (0 at the end).
    pub fn read(&mut self, fd: Fd, out: &mut [u8], offset: Option<u64>) -> Result<usize> {
        let start = self.read_position(fd, offset)?;
        let mut done = 0;
        while done < out.len() {
            let dst = &mut out[done..];
            let got = self.read_with(fd, start + done as u64, dst.len(), |src| {
                dst[..src.len()].copy_from_slice(src);
                true
            })?;
            match got {
                Some(n) if n > 0 => done += n,
                _ => break,
            }
        }
        if offset.is_none() {
            self.set_offset(fd, start + done as u64)?;
        }
        Ok(done)
    }

    /// Writes `data` at `offset` (or at the description's offset, or at the
    /// end with `O_APPEND`); returns bytes written (fewer if the data bound
    /// is reached part way).
    pub fn write(&mut self, fd: Fd, data: &[u8], offset: Option<u64>) -> Result<usize> {
        let start = self.write_position(fd, offset)?;
        let mut done = 0;
        while done < data.len() {
            let src = &data[done..];
            let wrote = self.write_with(fd, start + done as u64, src.len(), |dst| {
                dst.copy_from_slice(&src[..dst.len()]);
                true
            });
            match wrote {
                Ok(Some(n)) => done += n,
                Ok(None) => break,
                Err(e) if done == 0 => return Err(e),
                Err(_) => break,
            }
        }
        if offset.is_none() {
            self.set_offset(fd, start + done as u64)?;
        }
        Ok(done)
    }

    /// `lseek`.
    pub fn seek(&mut self, fd: Fd, offset: i64, whence: Whence) -> Result<u64> {
        let size = match self.desc(fd)?.target {
            Target::Inode(ino) => match &self.inode(ino).node {
                Node::File(f) => f.size,
                _ => 0,
            },
            Target::View(_) | Target::Revoked => {
                let file = self.through(fd)?.ok_or(Error::Io)?;
                file.read(|t, fd| match t.file(fd) {
                    Err(Error::Io) => Err(Error::Io),
                    file => Ok(file.map_or(0, |(_, size)| size)),
                })?
            }
            _ => return Err(Error::Invalid), // ESPIPE on Linux; checked by callers
        };
        let desc = self.desc_mut(fd)?;
        let base = match whence {
            Whence::Set => 0,
            Whence::Current => desc.offset as i64,
            Whence::End => size as i64,
        };
        let new = base
            .checked_add(offset)
            .filter(|&o| o >= 0)
            .ok_or(Error::Invalid)?;
        let moved = desc.offset != new as u64;
        desc.offset = new as u64;
        if moved && !self.places.is_empty() {
            let d = self.description(fd)?;
            self.set_place(d, None);
        }
        Ok(new as u64)
    }

    /// `ftruncate`.
    pub fn truncate(&mut self, fd: Fd, size: u64) -> Result<()> {
        if self.views.is_some()
            && let Some((file, own, owner)) = self.file_to_write(fd)?
        {
            let done = file.change(own, owner, |t, fd| match t.disk() {
                Some(_) => t.truncate_stored(fd, size),
                None => t.truncate(fd, size),
            });
            return self.changed(done);
        }
        let (ino, _, desc) = self.file_of(fd)?;
        if desc.flags & 3 == 0 {
            return Err(Error::Invalid);
        }
        if size > DATA_MAX {
            return Err(Error::TooBig);
        }
        self.may_change(&[ino])?;
        let account = self.account;
        let mut changing = self.changing();
        let mut aside = self.own.aside.take();
        let Node::File(file) = &mut self.inode_mut(ino).node else {
            self.own.aside = aside;
            return Err(Error::IsDir);
        };
        let blocks = (size as usize).div_ceil(BLOCK);
        let (gone, kept) = file.cut(blocks, account, &mut aside);
        let mut taken = 0;
        // Bytes past the new end of its last block must read as zero later.
        let keep = size as usize % BLOCK;
        if keep != 0
            && file.blocks.len() == blocks
            && let Some(last) = &mut file.blocks[blocks - 1]
            && last[keep..].iter().any(|&b| b != 0)
        {
            if last.account() != account {
                counted::take_over(last, account, &mut changing);
                taken = 1;
            }
            to_change(last, &mut changing)[keep..].fill(0);
            if taken > 0 {
                file.count_by(account);
            }
        }
        file.size = size;
        file.public = false;
        self.let_go(gone);
        self.take_blocks(taken);
        self.kept += kept;
        self.own.aside = aside;
        self.changed_block(changing);
        Ok(())
    }

    /// The regular file `fd` is open on, and its size, for mapping it.
    pub fn file(&self, fd: Fd) -> Result<(Ino, u64)> {
        if self.views.is_some() && self.through(fd)?.is_some() {
            return Err(Error::NoDevice); // a live view's file is not mapped
        }
        let Target::Inode(ino) = self.desc(fd)?.target else {
            return Err(Error::Invalid);
        };
        match &self.inode(ino).node {
            Node::File(f) => Ok((ino, f.size)),
            Node::Stored(f) => {
                self.disk_works()?;
                Ok((ino, f.size))
            }
            _ => Err(Error::IsDir),
        }
    }

    /// The regular file `path` names, and its size.
    pub fn file_at(&self, path: &[u8]) -> Result<(Ino, u64)> {
        let ino = self.program(None, path)?;
        Ok((ino, self.hold(ino)?.size()))
    }

    /// What `path` names from `dir`, if a program can start from there.
    pub(super) fn program(&self, dir: Option<Fd>, path: &[u8]) -> Result<Ino> {
        let path = &*self.plain(dir, path, true)?;
        match self.route(dir, path)? {
            Route::View { .. } => Err(Error::NoDevice),
            _ => self.lookup(dir, path),
        }
    }

    pub(super) fn hold(&self, ino: Ino) -> Result<HeldFile> {
        match &self.inode(ino).node {
            Node::File(_) => Ok(HeldFile(self.record(ino).clone(), ino)),
            Node::Dir { .. } => Err(Error::IsDir),
            Node::Stored(_) | Node::Socket(_) | Node::Link(_) | Node::Kept(_) | Node::Device(_) => {
                Err(Error::NoDevice)
            }
        }
    }

    /// The regular file `path` names, from directory `dir`, held as it is
    /// now (to start a program from it).
    pub fn held_file(&self, dir: Option<Fd>, path: &[u8]) -> Result<HeldFile> {
        self.hold(self.program(dir, path)?)
    }

    /// The regular file open as `fd`, as [`held_file`](Self::held_file).
    pub fn held_fd(&self, fd: Fd) -> Result<HeldFile> {
        match self.desc(fd)?.target {
            Target::Inode(ino) => self.hold(ino),
            _ => Err(Error::NoDevice),
        }
    }

    /// Page `index` (of [`BLOCK`] bytes) of regular file `ino`, as it is
    /// now; [`Error::BadFd`] if `ino` is no regular file.
    pub fn page(&self, ino: Ino, index: u64) -> Result<Page> {
        match self.inodes.get(ino as usize).and_then(Option::as_deref) {
            Some(Inode {
                node: Node::File(file),
                ..
            }) => Ok(file.page(index)),
            _ => Err(Error::BadFd),
        }
    }

    /// Makes every regular file public (design D21 of `add-cell-hierarchy`):
    /// the host publishes these files, the same for every cell given them
    /// and holding no secret. A write or truncation makes a file private
    /// again, in the cell that does it.
    pub fn publish(&mut self) {
        for ino in 0..self.inodes.len() as Ino {
            let private = matches!(
                self.inodes[ino as usize].as_deref().map(|i| &i.node),
                Some(Node::File(f)) if !f.public
            );
            if private && let Node::File(f) = &mut self.inode_mut(ino).node {
                f.public = true;
            }
        }
    }

    /// Every regular file, by inode, with its size.
    pub fn files(&self) -> impl Iterator<Item = (Ino, u64)> + '_ {
        self.inodes
            .iter()
            .enumerate()
            .filter_map(|(ino, i)| match i.as_deref().map(|i| &i.node) {
                Some(Node::File(f)) => Some((ino as Ino, f.size)),
                _ => None,
            })
    }

    /// Creates `path` with `data`, making its directories (host seeding of a
    /// cell's initial files).
    pub fn put_file(&mut self, path: &[u8], data: &[u8]) -> Result<()> {
        self.unasked(|t| t.put_file_in(path, data))
    }

    /// As [`put_file`](Self::put_file), into the files of a cell that runs:
    /// `NoMemory`, with nothing changed, without room for the directory and
    /// the file it would copy.
    pub fn write_file(&mut self, path: &[u8], data: &[u8]) -> Result<()> {
        let path = &*self.plain(None, path, true)?;
        let mut changed = [ROOT; 2];
        for part in path.split(|&b| b == b'/').filter(|p| !p.is_empty()) {
            let dir = changed[0];
            match self.step(dir, part) {
                Ok(next) => changed = [next; 2],
                Err(_) => {
                    if let Node::Dir { entries, .. } = &self.inode(dir).node {
                        changed[1] = entries.get(part).copied().unwrap_or(dir);
                    }
                    break;
                }
            }
        }
        if changed[0] == dev::DEV {
            return Err(Error::ReadOnly);
        }
        // A volume asks for its own, not for the directory it is mounted on.
        if let view::Route::Own = self.route(None, path)? {
            self.may_change(&changed)?;
        }
        self.put_file_in(path, data)
    }

    /// The most [`write_file`](Self::write_file) of `len` bytes to `path`
    /// adds: the memory it takes, and what these tables then hold more
    /// ([`charged`](Self::charged)). A file it writes over gives its blocks
    /// back, but memory only for those nothing else holds. Through a view it
    /// may add less.
    pub fn write_file_cost(&self, path: &[u8], len: usize) -> (u64, u64) {
        // One that cannot be followed is refused, and adds nothing.
        let Ok(path) = self.plain(None, path, true) else {
            return (0, 0);
        };
        let mut parts = path.split(|&b| b == b'/').filter(|p| !p.is_empty());
        let (mut dir, mut names, mut old) = (ROOT, 0, None);
        while let Some(part) = parts.next() {
            match self.step(dir, part) {
                Ok(next) => dir = next,
                Err(Error::NotDir) => {
                    if let Node::Dir { entries, .. } = &self.inode(dir).node {
                        old = entries.get(part).copied();
                    }
                    break;
                }
                Err(_) => {
                    let missing = core::iter::once(part).chain(parts);
                    names = missing.map(|p| NAME_COST + p.len() as u64).sum();
                    break;
                }
            }
        }
        let (block, blocks) = (BLOCK as u64, len.div_ceil(BLOCK) as u64);
        let (mut held, mut freed) = (0, 0);
        if let Some(ino) = old
            && let Node::File(file) = &self.inode(ino).node
        {
            let kept = file.held(self.account);
            let own = |b: &&Shared| !self.others_hold(ino, b);
            let alone = file.blocks.iter().flatten().filter(own).count() as u64;
            let slots = (kept.blocks + kept.apart + kept.holes) * SLOT_COST;
            held = kept.blocks * BLOCK_COST;
            held += kept.holes.min(self.holes) * SLOT_COST;
            freed = alone * block + slots;
        }
        let new = names + blocks * (block + SLOT_COST);
        (new.saturating_sub(freed), new.saturating_sub(held))
    }

    pub(super) fn put_file_in(&mut self, path: &[u8], data: &[u8]) -> Result<()> {
        let mut prefix = Vec::new();
        let parts: Vec<&[u8]> = path
            .split(|&b| b == b'/')
            .filter(|p| !p.is_empty())
            .collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            prefix.push(b'/');
            prefix.extend_from_slice(part);
            match self.mkdir(None, &prefix) {
                Ok(()) | Err(Error::Exists) => {}
                Err(e) => return Err(e),
            }
        }
        let flags = OpenFlags {
            write: true,
            create: true,
            truncate: true,
            ..OpenFlags::default()
        };
        let fd = self.open(None, path, flags, 1)?;
        let written = self.write(fd, data, None);
        self.close(fd)?;
        written.map(|_| ())
    }

    /// Bytes of file data this cell holds, blocks it shares with a fork
    /// included (what [`DATA_MAX`] limits).
    pub fn data_bytes(&self) -> u64 {
        (self.used + self.apart) * BLOCK as u64
    }
}
