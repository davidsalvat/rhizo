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
pub struct Crew {
    fs: Fs,
    members: u32,
    /// The processes that wait for a change of a pipe, an event counter or
    /// an `epoll` instance, and those to wake. Both have places for all.
    waiting: Vec<u32>,
    woken: Vec<u32>,
}

/// One process's hold on the files of its crew. It is no [`Fs`], and gives
/// their tables only while it has the lock: between two pieces of a call nothing can
/// take a process for a cell without files.
#[derive(Debug)]
pub struct Process<L> {
    crew: Arc<L>,
    own: Own,
    /// The descriptions, named by no descriptor, that say to the others
    /// where this process works and what it runs: what is there stays while
    /// it does, and is where a view that is made or goes puts it.
    works: Option<u32>,
    runs: Option<u32>,
    /// Whether a change it made is to wake others.
    wakes: bool,
}

impl Own {
    /// Of no process.
    const NOBODY: Self = Self {
        fds: Vec::new(),
        fd_limit: 0,
        cwd: ROOT,
        view_cwd: None,
        program: None,
        crew: 0,
        others: false,
    };
}

impl Crew {
    /// The tables. Nobody else may have them: a change would copy them, with
    /// the lock held and nothing counted.
    fn tables(&mut self) -> &mut Tables {
        Arc::get_mut(&mut self.fs.tables).expect("a crew's tables are its own")
    }
}

impl Tables {
    /// Where the process works is where its description `works` is.
    fn works_at(&mut self, works: u32) {
        let views = self.views();
        let desc = self.descs[works as usize].as_ref();
        (self.own.cwd, self.own.view_cwd) = match desc.expect("held").target {
            Target::Inode(ino) => (ino, None),
            Target::View(slot) => {
                let views = views.expect("a live view");
                let mount = views.file(slot).expect("open").mount();
                (views.mount(mount).at, Some(slot))
            }
            _ => unreachable!("a directory"),
        };
    }

    /// `place` is a description of `target` from now on.
    fn hold_place(&mut self, place: &mut Option<u32>, target: Option<Target>) {
        let had = place.and_then(|d| Some(self.descs[d as usize].as_ref()?.target));
        if had == target {
            return;
        }
        let new = target.map(|target| self.new_desc(target, PLACE));
        if let Some(old) = core::mem::replace(place, new) {
            self.descs[old as usize] = None;
        }
        match had {
            Some(Target::Inode(ino)) => self.maybe_free(ino),
            // Closed when the process left it; not if a view made of the
            // directory opened it for both.
            Some(Target::View(slot)) => self.drop_view_slot(slot),
            _ => {}
        }
    }
}

impl<L: CrewLock> Process<L> {
    /// The first process of a crew, the cell whose files `fs` are, behind
    /// the lock `lock` makes. The tables must be the cell's own ([`Fs::own`]).
    pub fn first(fs: Fs, lock: impl FnOnce(Crew) -> L) -> Self {
        assert!(!fs.is_shared(), "a crew's tables are its own");
        let mut crew = Crew {
            fs,
            members: 1,
            waiting: Vec::new(),
            woken: Vec::new(),
        };
        let mut own = core::mem::replace(&mut crew.tables().own, Own::NOBODY);
        own.crew = 1;
        Self {
            crew: Arc::new(lock(crew)),
            own,
            works: None,
            runs: None,
            wakes: false,
        }
    }

    /// Runs `piece`, one piece of a call of this process, on the tables with
    /// its own half in them: what a call reads and changes together goes in
    /// one. The lock is held meanwhile, so it neither waits nor ends the
    /// process: it returns what is to be done. It gets the tables and not
    /// their [`Fs`], of which it could keep a copy that shares them.
    pub fn on<R>(&mut self, piece: impl FnOnce(&mut Tables) -> R) -> R {
        let Self {
            crew,
            own,
            works,
            runs,
            wakes,
        } = self;
        crew.with(|crew| {
            own.others = crew.members > 1;
            let t = crew.tables();
            core::mem::swap(&mut t.own, own);
            works.iter().for_each(|&d| t.works_at(d));
            let seen = t.changes;
            let done = piece(t);
            let cwd = t
                .own
                .view_cwd
                .map_or(Target::Inode(t.own.cwd), Target::View);
            t.hold_place(works, Some(cwd));
            t.hold_place(runs, t.own.program.map(Target::Inode));
            core::mem::swap(&mut t.own, own);
            if t.changes != seen {
                crew.woken.append(&mut crew.waiting);
            }
            *wakes = !crew.woken.is_empty();
            done
        })
    }

    /// The process is to be woken by the next change of a pipe, an event
    /// counter or an `epoll` instance; or not, if there was one since `seen`
    /// ([`Tables::changes`]), and it looks again.
    pub fn wait(&mut self, seen: u64) -> bool {
        let number = self.own.crew;
        self.crew.with(|crew| {
            let same = crew.tables().changes == seen && !crew.woken.contains(&number);
            if same && !crew.waiting.contains(&number) {
                crew.waiting.push(number);
            }
            same
        })
    }

    /// Some of the processes to wake, 0 after the last: asked after a call,
    /// until there is none.
    pub fn take_woken(&mut self) -> [u32; 32] {
        let mut some = [0; 32];
        if self.wakes {
            self.wakes = self.crew.with(|crew| {
                let first = crew.woken.len().min(some.len());
                let to = some.iter_mut().zip(crew.woken.drain(..first));
                to.for_each(|(to, number)| *to = number);
                !crew.woken.is_empty()
            });
        }
        some
    }

    /// `fork`: process `number` of the crew, with the same descriptions open
    /// under the same numbers, the same working directory and the same
    /// program. `NoMemory`, and no process, without places for it among
    /// those that wait.
    pub fn fork(&mut self, number: u32) -> Result<Self> {
        let mut own = self.own.clone();
        own.crew = number;
        self.crew.with(|crew| {
            let members = crew.members as usize + 1;
            for list in [&mut crew.waiting, &mut crew.woken] {
                let more = members - list.len();
                list.try_reserve(more).map_err(|_| Error::NoMemory)?;
            }
            crew.members += 1;
            Ok(())
        })?;
        self.on(|fs| {
            for &(d, _) in own.fds.iter().flatten() {
                let desc = fs.descs[d as usize].as_mut();
                desc.expect("descriptions in use").refs += 1;
            }
            (own.cwd, own.program) = (fs.own.cwd, fs.own.program);
            own.view_cwd = fs.own.view_cwd.map(|slot| fs.copy_view_slot(slot));
        });
        let mut child = Self {
            crew: self.crew.clone(),
            own,
            works: None,
            runs: None,
            wakes: false,
        };
        child.on(|_| {});
        Ok(child)
    }

    /// Closes all the process has open, before it [leaves](Self::leave).
    /// `NoMemory`, and nothing closed, without [room](Tables::grant) for
    /// what that copies.
    pub fn close_all(&mut self) -> Result<()> {
        self.on(|fs| {
            fs.close_range(0, Fd::MAX)?;
            fs.leave_view_cwd();
            fs.own.cwd = ROOT;
            fs.leave_program();
            Ok(())
        })
    }

    /// The process ended, with nothing open any more, and those its closes
    /// woke [taken](Self::take_woken): after this nobody says who they are.
    /// The last one gives the crew's files back; of two that leave at once,
    /// one is the last.
    pub fn leave(mut self) -> Option<Fs> {
        let open = self.own.fds.iter().any(Option::is_some) || self.own.program.is_some();
        assert!(!open, "a process closes its files first");
        self.crew.with(|crew| {
            crew.tables().hold_place(&mut self.works, None);
            crew.members -= 1;
            crew.waiting.retain(|&n| n != self.own.crew);
            crew.woken.retain(|&n| n != self.own.crew);
        });
        Arc::into_inner(self.crew).map(|lock| lock.into_inner().fs)
    }
}
