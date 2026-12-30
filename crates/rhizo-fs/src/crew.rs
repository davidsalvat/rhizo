//! The files of a crew, the processes of one cell (design D5 of
//! `add-cell-processes`): one [`Fs`] behind a lock, and what is each
//! process's own beside it.

use super::*;

/// The lock a crew's files are behind, given by the kernel (a spinlock
/// across CPUs) or by host tests.
pub trait CrewLock {
    /// Runs `f` once on the crew's files, alone.
    fn with<R>(&self, f: impl FnOnce(&mut Crew) -> R) -> R;

    /// The files, once no process has them any more.
    fn into_inner(self) -> Crew;
}

/// What the processes of a crew share of their files: tables that are no
/// other cell's, with nobody's descriptors in them between two calls.
#[derive(Debug)]
pub struct Crew(Fs);

/// One process's hold on the files of its crew. It is no [`Fs`], and gives
/// one only while it has the lock: between two pieces of a call nothing can
/// take a process for a cell without files.
#[derive(Debug)]
pub struct Process<L> {
    crew: Arc<L>,
    own: Own,
}

impl Own {
    /// Of no process.
    const NOBODY: Self = Self {
        fds: Vec::new(),
        fd_limit: 0,
        cwd: ROOT,
        view_cwd: None,
        program: None,
    };
}

impl Crew {
    /// The tables. Nobody else may have them: a change would copy them, with
    /// the lock held and nothing counted.
    fn tables(&mut self) -> &mut Tables {
        Arc::get_mut(&mut self.0.tables).expect("a crew's tables are its own")
    }
}

impl<L: CrewLock> Process<L> {
    /// The first process of a crew, the cell whose files `fs` are, behind
    /// the lock `lock` makes. The tables must be the cell's own ([`Fs::own`]).
    pub fn first(fs: Fs, lock: impl FnOnce(Crew) -> L) -> Self {
        assert!(!fs.is_shared(), "a crew's tables are its own");
        let mut crew = Crew(fs);
        let own = core::mem::replace(&mut crew.tables().own, Own::NOBODY);
        Self {
            crew: Arc::new(lock(crew)),
            own,
        }
    }

    /// Runs `piece`, one piece of a call of this process, on the files with
    /// its own half in them: what a call reads and changes together goes in
    /// one. The lock is held meanwhile, so it neither waits nor ends the
    /// process: it returns what is to be done.
    pub fn on<R>(&mut self, piece: impl FnOnce(&mut Fs) -> R) -> R {
        let own = &mut self.own;
        self.crew.with(|crew| {
            core::mem::swap(&mut crew.tables().own, own);
            let done = piece(&mut crew.0);
            core::mem::swap(&mut crew.tables().own, own);
            done
        })
    }

    /// `fork`: another process with the same descriptions open under the
    /// same numbers, the same working directory and the same program.
    pub fn fork(&mut self) -> Self {
        let mut own = self.own.clone();
        self.on(|fs| {
            for &(d, _) in own.fds.iter().flatten() {
                let desc = fs.descs[d as usize].as_mut();
                desc.expect("descriptions in use").refs += 1;
            }
            own.view_cwd = own.view_cwd.map(|slot| fs.copy_view_slot(slot));
        });
        Self {
            crew: self.crew.clone(),
            own,
        }
    }

    /// Closes all the process has open, before it [leaves](Self::leave).
    /// `NoMemory`, and nothing closed, without [room](Tables::grant) for
    /// what that copies.
    pub fn close_all(&mut self) -> Result<()> {
        self.on(|fs| {
            fs.close_range(0, Fd::MAX)?;
            fs.leave_view_cwd();
            fs.leave_program();
            Ok(())
        })
    }

    /// The process ended, with nothing open any more. The last one gives the
    /// crew's files back; of two that leave at once, one is the last.
    pub fn leave(self) -> Option<Fs> {
        let open = self.own.fds.iter().any(Option::is_some);
        assert!(!open, "a process closes its files first");
        Arc::into_inner(self.crew).map(|lock| lock.into_inner().0)
    }
}
