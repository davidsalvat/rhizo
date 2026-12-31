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

/// A cell's files as its system calls reach them: the [`Fs`] of a cell of
/// one process, or a [`Process`] of a crew. The kernel chooses for each call,
/// which is compiled for both, so that a cell that is no crew asks nothing.
///
/// A piece holds the files for itself: none can be inside another.
pub trait Files {
    /// Whether they are a process's, of a crew.
    const CREW: bool;

    /// Runs `piece` on the tables, to read.
    fn look<R>(&mut self, piece: impl FnOnce(&Tables) -> R) -> R;

    /// Runs `piece` on the tables, to change them ([`Process::on`]).
    fn on<R>(&mut self, piece: impl FnOnce(&mut Tables) -> R) -> R;

    /// [`on`](Self::on), with what is beside the tables.
    fn whole<R>(&mut self, piece: impl FnOnce(&mut Fs) -> R) -> R;

    /// [`on`](Self::on), for a piece that moves bytes at the spot `of` gives.
    /// `Wait`, and it does not run, while a call of another thread, `tid`
    /// being this one, has its turn there: its process is to be woken when
    /// that ends. The call keeps the spot as its turn if the piece says so,
    /// beside its answer; `NoMemory` without room to note it.
    fn turn<R>(
        &mut self,
        tid: u32,
        of: impl FnOnce(&Tables) -> Spot,
        piece: impl FnOnce(&mut Tables) -> (R, bool),
    ) -> Result<R>;

    /// A call of this process begins.
    fn begins(&mut self);

    /// The call waits for descriptors: the process is to be woken by the next
    /// change of a pipe, an event counter or an `epoll` instance, and at once
    /// if another process made one since the call's first piece.
    fn waits(&mut self);

    /// Whether a thread of this process may have a turn.
    fn in_turn(&self) -> bool;

    /// Ends the turns of this process's threads whose calls do not go on,
    /// and says whether there was one.
    fn end_turns(&mut self, goes_on: impl Fn(u32) -> bool) -> bool;

    /// Sets `blocks` aside for the next piece, which adds or copies as many:
    /// none is allocated or freed while the files are held for others too.
    fn spare(&mut self, blocks: usize);

    /// The files of a cell of one process, whose tables a copy of it may
    /// share.
    fn alone(&mut self) -> Option<&mut Fs>;

    /// Whether the tables are to be made its own before a change
    /// ([`Fs::is_shared`]). A crew's always are.
    fn is_shared(&self) -> bool;

    /// What the files hold. Of two readings the difference is what the calls
    /// of this process changed between them, whatever others of its crew did.
    fn sums(&mut self) -> Sums;

    /// [`Tables::copied`], as [`sums`](Self::sums).
    fn copied(&mut self) -> u64;

    /// [`Fs::sockets_left`].
    fn sockets_left(&mut self) -> usize;

    /// [`Fs::exec`].
    fn exec(&mut self, file: &HeldFile) -> Result<()>;

    /// [`Fs::lend`].
    fn lend(&mut self, paid: u64);

    /// [`Fs::end_lend`].
    fn end_lend(&mut self) -> u64;

    /// [`Fs::may_have_back`].
    fn may_have_back(&mut self, short: bool) -> bool;

    /// [`Fs::lent_back`].
    fn lent_back(&mut self) -> u64;
}

impl Files for Fs {
    const CREW: bool = false;

    #[inline(always)]
    fn look<R>(&mut self, piece: impl FnOnce(&Tables) -> R) -> R {
        piece(self)
    }

    #[inline(always)]
    fn on<R>(&mut self, piece: impl FnOnce(&mut Tables) -> R) -> R {
        piece(self)
    }

    fn whole<R>(&mut self, piece: impl FnOnce(&mut Fs) -> R) -> R {
        piece(self)
    }

    #[inline(always)]
    fn turn<R>(
        &mut self,
        _: u32,
        _: impl FnOnce(&Tables) -> Spot,
        piece: impl FnOnce(&mut Tables) -> (R, bool),
    ) -> Result<R> {
        Ok(piece(self).0)
    }

    #[inline(always)]
    fn begins(&mut self) {}

    #[inline(always)]
    fn waits(&mut self) {}

    #[inline(always)]
    fn in_turn(&self) -> bool {
        false
    }

    #[inline(always)]
    fn end_turns(&mut self, _: impl Fn(u32) -> bool) -> bool {
        false
    }

    #[inline(always)]
    fn spare(&mut self, _: usize) {}

    #[inline(always)]
    fn alone(&mut self) -> Option<&mut Fs> {
        Some(self)
    }

    #[inline(always)]
    fn is_shared(&self) -> bool {
        Fs::is_shared(self)
    }

    #[inline(always)]
    fn sums(&mut self) -> Sums {
        Tables::sums(self)
    }

    #[inline(always)]
    fn copied(&mut self) -> u64 {
        Tables::copied(self)
    }

    #[inline(always)]
    fn sockets_left(&mut self) -> usize {
        Fs::sockets_left(self)
    }

    #[inline(always)]
    fn exec(&mut self, file: &HeldFile) -> Result<()> {
        Fs::exec(self, file)
    }

    #[inline(always)]
    fn lend(&mut self, paid: u64) {
        Fs::lend(self, paid);
    }

    #[inline(always)]
    fn end_lend(&mut self) -> u64 {
        Fs::end_lend(self)
    }

    #[inline(always)]
    fn may_have_back(&mut self, short: bool) -> bool {
        Fs::may_have_back(self, short)
    }

    #[inline(always)]
    fn lent_back(&mut self) -> u64 {
        Fs::lent_back(self)
    }
}

impl<L: CrewLock> Files for Process<L> {
    const CREW: bool = true;

    fn look<R>(&mut self, piece: impl FnOnce(&Tables) -> R) -> R {
        self.on(|t| piece(t))
    }

    fn on<R>(&mut self, piece: impl FnOnce(&mut Tables) -> R) -> R {
        Process::on(self, piece)
    }

    fn whole<R>(&mut self, piece: impl FnOnce(&mut Fs) -> R) -> R {
        self.hold(|crew| piece(&mut crew.fs))
    }

    fn turn<R>(
        &mut self,
        tid: u32,
        of: impl FnOnce(&Tables) -> Spot,
        piece: impl FnOnce(&mut Tables) -> (R, bool),
    ) -> Result<R> {
        let me = (self.mine.own.crew, tid);
        let (done, keeps) = self.hold(|crew| {
            let spot = of(crew.tables());
            if crew.turns.iter().any(|t| t.0 != me && t.1.meets(&spot)) {
                if !crew.waiting.contains(&me.0) {
                    crew.waiting.push(me.0);
                }
                return Err(Error::Wait);
            }
            crew.turns.try_reserve(1).map_err(|_| Error::NoMemory)?;
            let (done, keeps) = piece(crew.tables());
            if keeps && !crew.turns.contains(&(me, spot)) {
                crew.turns.push((me, spot));
            }
            Ok((done, keeps))
        })?;
        self.mine.turns |= keeps;
        Ok(done)
    }

    fn begins(&mut self) {
        self.mine.seen = None;
    }

    fn waits(&mut self) {
        let Some(seen) = self.mine.seen else { return };
        if !self.wait(seen) {
            let me = self.mine.own.crew;
            self.crew.with(|crew| {
                if !crew.woken.contains(&me) {
                    crew.woken.push(me);
                }
            });
            self.mine.wakes = true;
        }
    }

    fn in_turn(&self) -> bool {
        self.mine.turns
    }

    fn end_turns(&mut self, goes_on: impl Fn(u32) -> bool) -> bool {
        let me = self.mine.own.crew;
        let (ended, left) = self.hold(|crew| {
            let had = crew.turns.len();
            crew.turns.retain(|&((p, tid), _)| p != me || goes_on(tid));
            let ended = crew.turns.len() != had;
            if ended {
                crew.woken.append(&mut crew.waiting);
            }
            (ended, crew.turns.iter().any(|t| t.0.0 == me))
        });
        self.mine.turns = left;
        ended
    }

    fn spare(&mut self, blocks: usize) {
        let aside = self.mine.own.aside.as_mut().expect("a process has one");
        aside.spare.resize_with(blocks, empty_block);
    }

    fn alone(&mut self) -> Option<&mut Fs> {
        None
    }

    fn is_shared(&self) -> bool {
        false
    }

    fn sums(&mut self) -> Sums {
        self.mine.sums
    }

    fn copied(&mut self) -> u64 {
        self.mine.copied
    }

    fn sockets_left(&mut self) -> usize {
        self.on(|t| t.sockets_left())
    }

    fn exec(&mut self, file: &HeldFile) -> Result<()> {
        self.on(|t| t.exec(file))
    }

    fn lend(&mut self, paid: u64) {
        if paid > 0 {
            let mut asked = core::mem::take(&mut self.mine.asked);
            // Not in the hold: as many as the operation asked for.
            asked.reserve(self.mine.own.sharing.len());
            self.on(|t| t.lends(paid, |old| asked.push(old)));
            self.mine.asked = asked;
        }
    }

    fn end_lend(&mut self) -> u64 {
        // What is left of it was not copied.
        let left = self.mine.asked.drain(..).map(|(_, _, bytes)| bytes);
        left.sum::<u64>() + core::mem::take(&mut self.mine.back)
    }

    fn may_have_back(&mut self, short: bool) -> bool {
        self.crew.with(|crew| crew.fs.may_have_back(short))
    }

    fn lent_back(&mut self) -> u64 {
        self.crew.with(|crew| crew.fs.lent_back())
    }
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
    /// The calls of several pieces under way, each by its process and thread,
    /// and where no other call may move bytes before it ends.
    turns: Vec<((u32, u32), Spot)>,
}

/// Where a call moves bytes, for the [turns](Files::turn) of a crew: at the
/// offset of a description, in a file that it changes, or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    offset: Option<u32>,
    file: Option<u64>,
}

impl Spot {
    /// Of a call that no other waits for.
    pub const NONE: Self = Self {
        offset: None,
        file: None,
    };

    fn meets(&self, other: &Self) -> bool {
        self.offset.is_some() && self.offset == other.offset
            || self.file.is_some() && self.file == other.file
    }
}

/// One process's hold on the files of its crew. It is no [`Fs`], and gives
/// their tables only while it has the lock: between two pieces of a call
/// nothing can take a process for a cell without files.
#[derive(Debug)]
pub struct Process<L> {
    crew: Arc<L>,
    mine: Mine,
}

/// What of the files is one process's: its half of the tables, in them while
/// it has the lock.
#[derive(Debug)]
struct Mine {
    own: Own,
    /// The descriptions, named by no descriptor, that say to the others
    /// where this process works and what it runs: what is there stays while
    /// it does, and is where a view that is made or goes puts it.
    works: Option<u32>,
    runs: Option<u32>,
    /// Whether a change it made is to wake others.
    wakes: bool,
    /// Whether a thread of it may have a turn.
    turns: bool,
    /// [`Tables::changes`] as the call under way found it, and as its own
    /// pieces left it since if nobody else changed anything.
    seen: Option<u64>,
    /// What its pieces changed, added up from [`START`].
    sums: Sums,
    copied: u64,
    /// What its operation under way may copy, with the bytes counted for it
    /// ([`Fs::lent_in_crew`]), and those of them that count no more.
    asked: Vec<copies::Old>,
    back: u64,
}

/// Where the sums of a process start: far from 0, as it may let go of more
/// than it took.
const START: u64 = 1 << 40;

impl Mine {
    fn new(mut own: Own) -> Self {
        own.aside = Some(Box::default());
        Self {
            own,
            works: None,
            runs: None,
            wakes: false,
            turns: false,
            seen: None,
            sums: Sums {
                charged: START,
                names: START,
                kept: START,
                sockets: START,
                pipes: START,
            },
            copied: START,
            asked: Vec::new(),
            back: 0,
        }
    }
}

/// What the tables were as a piece began.
struct Before {
    changes: u64,
    sums: Sums,
    copied: u64,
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
        room: 0,
        copies: Copies::NONE,
        sharing: Vec::new(),
        released: Vec::new(),
        dropped: Vec::new(),
        aside: None,
    };
}

impl Crew {
    /// The tables. Nobody else may have them: a change would copy them, with
    /// the lock held and nothing counted.
    fn tables(&mut self) -> &mut Tables {
        Arc::get_mut(&mut self.fs.tables).expect("a crew's tables are its own")
    }

    /// Puts the half of a process in the tables; gives what they are until
    /// now. In the code once, as [`leave`](Self::leave) is, and
    /// not with each piece.
    #[inline(never)]
    fn enter(&mut self, mine: &mut Mine) -> Before {
        mine.own.others = self.members > 1;
        if !mine.asked.is_empty() {
            mine.back += self.fs.lent_in_crew(&mut mine.asked, false);
        }
        let t = self.tables();
        core::mem::swap(&mut t.own, &mut mine.own);
        mine.works.iter().for_each(|&d| t.works_at(d));
        Before {
            changes: t.changes,
            sums: t.sums(),
            copied: t.copied,
        }
    }

    /// Takes the half of a process back after a piece, and says whom to wake
    /// if the tables changed since `was`. What the piece added or took is
    /// the process's to count, once the lock is let go of.
    #[inline(never)]
    fn leave(&mut self, mine: &mut Mine, was: &Before) {
        if !mine.asked.is_empty() {
            mine.back += self.fs.lent_in_crew(&mut mine.asked, true);
        }
        let t = self.tables();
        let (cwd, program) = t.own.places();
        t.hold_place(&mut mine.works, cwd);
        t.hold_place(&mut mine.runs, program);
        core::mem::swap(&mut t.own, &mut mine.own);
        let is = t.sums();
        let sums = &mut mine.sums;
        for (sum, was, is) in [
            (&mut sums.charged, was.sums.charged, is.charged),
            (&mut sums.names, was.sums.names, is.names),
            (&mut sums.kept, was.sums.kept, is.kept),
            (&mut sums.sockets, was.sums.sockets, is.sockets),
            (&mut sums.pipes, was.sums.pipes, is.pipes),
            (&mut mine.copied, was.copied, t.copied),
        ] {
            *sum = sum.wrapping_add(is).wrapping_sub(was);
        }
        let changes = t.changes;
        if changes != was.changes {
            self.woken.append(&mut self.waiting);
        }
        if mine.seen.is_none_or(|seen| seen == was.changes) {
            mine.seen = Some(changes);
        }
        mine.wakes = !self.woken.is_empty();
    }
}

impl Own {
    /// What the process's two places are: where it works and what it runs.
    fn places(&self) -> (Option<Target>, Option<Target>) {
        let cwd = (self.view_cwd).map_or(Target::Inode(self.cwd), Target::View);
        (Some(cwd), self.program.map(Target::Inode))
    }
}

impl Tables {
    /// The spot of a call on `fd`: with `offset`, at its description's; with
    /// `changes`, in its file.
    pub fn spot(&self, fd: Fd, offset: bool, changes: bool) -> Spot {
        let file = || Some(self.fstat(fd).ok()??.ino);
        Spot {
            offset: offset.then(|| self.description(fd).ok()).flatten(),
            file: changes.then(file).flatten(),
        }
    }

    /// The spot of a call that changes the file at `path`.
    pub fn spot_at(&self, dirfd: Option<Fd>, path: &[u8]) -> Spot {
        let file = self.stat(dirfd, path).ok().map(|s| s.ino);
        Spot { offset: None, file }
    }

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
            turns: Vec::new(),
        };
        let mut own = core::mem::replace(&mut crew.tables().own, Own::NOBODY);
        own.crew = 1;
        Self {
            crew: Arc::new(lock(crew)),
            mine: Mine::new(own),
        }
    }

    /// Runs `piece`, one piece of a call of this process, on the tables with
    /// its own half in them: what a call reads and changes together goes in
    /// one. The lock is held meanwhile, so it neither waits nor ends the
    /// process: it returns what is to be done. It gets the tables and not
    /// their [`Fs`], of which it could keep a copy that shares them.
    pub fn on<R>(&mut self, piece: impl FnOnce(&mut Tables) -> R) -> R {
        self.hold(|crew| piece(crew.tables()))
    }

    fn hold<R>(&mut self, piece: impl FnOnce(&mut Crew) -> R) -> R {
        let Self { crew, mine } = self;
        let done = crew.with(|crew| {
            let was = crew.enter(mine);
            let done = piece(crew);
            crew.leave(mine, &was);
            done
        });
        if let Some(aside) = &mut mine.own.aside {
            let (kept, copied) = aside.let_go();
            mine.sums.kept += kept * BLOCK as u64;
            mine.copied += copied;
        }
        done
    }

    /// The process is to be woken by the next change of a pipe, an event
    /// counter or an `epoll` instance; or not, if there was one since `seen`
    /// ([`Tables::changes`]), and it looks again.
    pub fn wait(&mut self, seen: u64) -> bool {
        let number = self.mine.own.crew;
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
        if self.mine.wakes {
            self.mine.wakes = self.crew.with(|crew| {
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
        let mut own = self.mine.own.clone();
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
        let mut mine = Mine::new(own);
        let made = self.on(|fs| {
            // Its two places are held from here, with room asked for: what
            // they name may go once the lock is let go of.
            fs.descs.try_reserve(2).map_err(|_| Error::NoMemory)?;
            let own = &mut mine.own;
            for &(d, _) in own.fds.iter().flatten() {
                let desc = fs.descs[d as usize].as_mut();
                desc.expect("descriptions in use").refs += 1;
            }
            (own.cwd, own.program) = (fs.own.cwd, fs.own.program);
            own.view_cwd = fs.own.view_cwd.map(|slot| fs.copy_view_slot(slot));
            let (cwd, program) = own.places();
            fs.hold_place(&mut mine.works, cwd);
            fs.hold_place(&mut mine.runs, program);
            Ok(())
        });
        if made.is_err() {
            self.crew.with(|crew| crew.members -= 1);
        }
        made?;
        Ok(Self {
            crew: self.crew.clone(),
            mine,
        })
    }

    /// The files of a cell of one process again, as this one is alone in its
    /// crew; itself if it is not.
    pub fn alone(self: Box<Self>) -> core::result::Result<Fs, Box<Self>> {
        // A count of one stays one: nobody else has it to give.
        if Arc::strong_count(&self.crew) > 1 {
            return Err(self);
        }
        let Self { crew, mut mine } = *self;
        let mut crew = Arc::into_inner(crew).expect("counted").into_inner();
        let t = crew.tables();
        core::mem::swap(&mut t.own, &mut mine.own);
        t.hold_place(&mut mine.works, None);
        t.hold_place(&mut mine.runs, None);
        (t.own.crew, t.own.others, t.own.aside) = (0, false, None);
        Ok(crew.fs)
    }

    /// Closes all the process has open, before it [leaves](Self::leave).
    /// What that copies is not asked for: nothing refuses an end.
    pub fn close_all(&mut self) {
        self.end_turns(|_| false);
        self.on(|fs| {
            fs.unasked(|fs| {
                let closed = fs.close_range(0, Fd::MAX);
                debug_assert_eq!(closed, Ok(()), "not asked for");
                fs.leave_view_cwd();
                fs.own.cwd = ROOT;
                fs.leave_program();
            });
        });
    }

    /// The process ended, with nothing open any more, and those its closes
    /// woke [taken](Self::take_woken): after this nobody says who they are.
    /// The last one gives the crew's files back; of two that leave at once,
    /// one is the last.
    pub fn leave(mut self) -> Option<Fs> {
        let open = self.mine.own.fds.iter().any(Option::is_some) || self.mine.own.program.is_some();
        assert!(!open, "a process closes its files first");
        self.crew.with(|crew| {
            crew.tables().hold_place(&mut self.mine.works, None);
            crew.members -= 1;
            crew.waiting.retain(|&n| n != self.mine.own.crew);
            crew.woken.retain(|&n| n != self.mine.own.crew);
        });
        Arc::into_inner(self.crew).map(|lock| lock.into_inner().fs)
    }
}
