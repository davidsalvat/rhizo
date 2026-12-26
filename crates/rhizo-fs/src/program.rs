//! The file a cell's program was started from, which it opens as
//! `/proc/self/exe` (design D3 of `add-bun-workload`).
//!
//! It is held as an open file is: it stays when its name goes. Opening it
//! to write or to empty it is refused (`ETXTBSY`), as Linux does while a
//! program runs, so it always holds the bytes the cell started from. No
//! encoding names it: the kernel keeps its number beside a snapshot it
//! holds, and a cell loaded from bytes has none.

use super::*;
use copies::NO_PROGRAM;

impl Fs {
    /// The cell's program is the regular file `path` names, from which it
    /// was just started; none if a descriptor may write to that file.
    /// Copies no table others share.
    pub fn set_program(&mut self, path: &[u8]) {
        let program = self.file_at(path).ok().map(|(ino, _)| ino).filter(|&ino| {
            let writes = |d: &Desc| d.target == Target::Inode(ino) && d.flags & 3 != 0;
            !self.descs.iter().flatten().any(writes)
        });
        self.hold_program(program);
    }

    /// The number of the program's file while it has a name: what an
    /// encoding of these files holds.
    pub fn named_program(&self) -> Option<Ino> {
        let program = match self.program {
            ROOT => self.tables.program,
            NO_PROGRAM => None,
            waiting => Some(waiting),
        };
        program.filter(|&ino| self.inode(ino).links > 0)
    }

    /// The program is `ino`, as [`named_program`](Self::named_program) said
    /// of the files whose encoding these were decoded from.
    pub fn restore_program(&mut self, ino: Ino) {
        let file = self.inodes.get(ino as usize).and_then(Option::as_deref);
        if file.is_some_and(|i| matches!(i.node, Node::File(_))) {
            self.hold_program(Some(ino));
        }
    }

    fn hold_program(&mut self, program: Option<Ino>) {
        match self.is_shared() {
            true => self.program = program.unwrap_or(NO_PROGRAM),
            false => Arc::make_mut(&mut self.tables).program = program,
        }
    }
}

impl Tables {
    /// Opens the program's file, to read. `flags` is [`O_PATH_FLAG`] or 0.
    pub fn open_program(&mut self, flags: u32) -> Result<Fd> {
        let ino = self.program.ok_or(Error::NotFound)?;
        let desc = self.new_desc(Target::Inode(ino), flags);
        self.new_fd(desc, 0, false)
            .inspect_err(|_| self.free_desc(desc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: &[u8] = b"/bin/prog";
    const READ: OpenFlags = OpenFlags {
        read: true,
        write: false,
        create: false,
        exclusive: false,
        truncate: false,
        append: false,
        directory: false,
    };
    const WRITE: OpenFlags = OpenFlags {
        write: true,
        ..READ
    };

    /// Files with a program at [`PATH`], and a cell started from them.
    fn started() -> (Fs, Fs) {
        let mut source = Fs::new();
        source.put_file(PATH, b"PROGRAM").unwrap();
        let mut cell = source.clone();
        cell.set_program(PATH);
        assert!(cell.shares_with(&source), "no table is copied");
        (source, cell)
    }

    /// What `/proc/self/exe` reads, as a system call opens it.
    fn exe(fs: &mut Fs) -> Result<Vec<u8>> {
        fs.own();
        let fd = fs.open_program(0)?;
        let mut out = vec![0; 100];
        let n = fs.read(fd, &mut out, None)?;
        out.truncate(n);
        assert_eq!(fs.write(fd, b"x", None), Err(Error::BadFd));
        fs.close(fd)?;
        Ok(out)
    }

    fn reloaded(fs: &Fs) -> Fs {
        let mut bytes = Vec::new();
        fs.encode(&mut bytes);
        assert_eq!(bytes.len(), fs.encoded_len());
        Fs::decode(&bytes).expect("what a cell's files encode to is valid")
    }

    /// The program's file cannot be written or emptied, by any name it gets,
    /// by the cell or the host; that of the files it was started from can.
    #[test]
    fn a_running_program_is_not_written_over() {
        let (mut source, mut cell) = started();
        assert_eq!(exe(&mut cell).unwrap(), b"PROGRAM");
        cell.room = u64::MAX;
        for name in [PATH, b"/bin/other"] {
            let _ = cell.rename(None, PATH, None, name);
            let emptied = OpenFlags {
                truncate: true,
                ..WRITE
            };
            assert_eq!(cell.open(None, name, WRITE, 1), Err(Error::TextBusy));
            assert_eq!(cell.open(None, name, emptied, 1), Err(Error::TextBusy));
            assert_eq!(cell.write_file(name, b"new"), Err(Error::TextBusy));
            assert!(cell.open(None, name, READ, 0).is_ok());
        }
        assert_eq!(exe(&mut cell).unwrap(), b"PROGRAM");
        source.put_file(PATH, b"new").unwrap();
        let mut copy = cell.clone();
        assert_eq!(exe(&mut copy).unwrap(), b"PROGRAM");
    }

    /// Its name gone, the program is still the file it was, and never the
    /// one made in its place; saved then, none is known.
    #[test]
    fn a_file_in_the_programs_place_is_not_the_program() {
        let (_, mut cell) = started();
        cell.own();
        cell.room = u64::MAX;
        let held = cell.data_bytes();
        cell.unlink(None, PATH, false).unwrap();
        cell.put_file(PATH, b"IMPOSTOR").unwrap();
        assert_eq!(exe(&mut cell).unwrap(), b"PROGRAM");
        assert_eq!(cell.data_bytes(), held + BLOCK as u64, "counted once");
        assert_eq!(cell.named_program(), None);
        let mut loaded = reloaded(&cell);
        assert_eq!(exe(&mut loaded), Err(Error::NotFound));
        assert_eq!(loaded.data_bytes(), BLOCK as u64, "only the new file");
    }

    /// Resumed in this kernel, the program is told by its number; loaded
    /// from bytes, none is. A descriptor of it is an open file in both.
    #[test]
    fn saved_files_name_no_program() {
        let (_, mut cell) = started();
        let named = cell.named_program().expect("it has a name");
        cell.own();
        assert_eq!(cell.named_program(), Some(named));
        let fd = cell.open_program(0).unwrap();
        let mut loaded = reloaded(&cell);
        assert_eq!(loaded.named_program(), None);
        assert_eq!(exe(&mut loaded), Err(Error::NotFound));
        let mut out = [0; 7];
        assert_eq!(loaded.read(fd, &mut out, None), Ok(7));
        assert_eq!(&out, b"PROGRAM");
        let mut resumed = reloaded(&cell);
        resumed.restore_program(named);
        assert_eq!(exe(&mut resumed).unwrap(), b"PROGRAM");
        // Open and without a name, it is saved as any open file.
        cell.room = u64::MAX;
        cell.unlink(None, PATH, false).unwrap();
        let mut loaded = reloaded(&cell);
        assert_eq!(loaded.read(fd, &mut out, None), Ok(7));
        assert_eq!(exe(&mut loaded), Err(Error::NotFound));
    }

    /// A program a descriptor may write to is not told: its bytes could
    /// change. Neither is that of the cell these files are a copy of.
    #[test]
    fn a_program_open_to_write_is_not_told() {
        let (_, mut parent) = started();
        parent.own();
        parent.put_file(b"/bin/tool", b"TOOL").unwrap();
        parent.open(None, b"/bin/tool", WRITE, 1).unwrap();
        let mut child = parent.clone();
        child.set_program(b"/bin/tool");
        assert_eq!(child.named_program(), None);
        assert_eq!(exe(&mut child), Err(Error::NotFound));
        assert_eq!(exe(&mut parent).unwrap(), b"PROGRAM");
    }
}
