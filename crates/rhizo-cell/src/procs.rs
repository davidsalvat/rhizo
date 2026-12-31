//! The processes of a crew (change `add-cell-processes`, designs D7 and
//! D9): who is whose parent, groups and sessions, and what is left of those
//! that ended until their parent waits for them. Plain data: the kernel
//! keeps one [`Crew`] per lead and calls it under the records' lock, sends
//! the signals and wakes the threads it names after letting go of it.

use alloc::vec::Vec;

pub const SIGCHLD: u8 = 17;

/// How a process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// `exit_group` with this status.
    Exited(i32),
    /// Ended by this signal.
    Signaled(u8),
}

impl How {
    /// The status `wait4` writes, as Linux encodes it.
    pub fn status(self) -> i32 {
        match self {
            Self::Exited(code) => (code & 0xff) << 8,
            Self::Signaled(signal) => i32::from(signal & 0x7f),
        }
    }
}

/// What is kept of a process that ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct End {
    pub how: How,
    /// The CPU time it used.
    pub cpu_ns: u64,
}

/// One process of a crew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Process {
    /// Its number in the crew, all that a program sees (design D8): the
    /// lead's is 1.
    pub id: u32,
    /// Its cell, as the kernel knows it.
    pub cell: u32,
    /// Its parent, live or the lead; 0 for the lead.
    pub parent: u32,
    pub group: u32,
    pub session: u32,
    /// The signal its parent gets at its end, 0 for none.
    pub exit_signal: u8,
    /// It called `execve`: its parent moves it to no other group.
    pub execed: bool,
    /// `None` while it is live.
    pub end: Option<End>,
}

/// Why a call on the records fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// No place for one more process, or no number (`EAGAIN`).
    Full,
    /// No memory for its record (`ENOMEM`).
    NoMemory,
    /// No such process, or not one the caller may name (`ESRCH`).
    NoProcess,
    /// Not allowed (`EPERM`).
    NotAllowed,
    /// The child has called `execve` (`EACCES`).
    Execed,
}

/// Whom the end of a process is told to: each gets the signals, and its
/// threads in `wait4` wake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Told {
    /// The parent, and the signal it gets (0: none).
    pub parent: u32,
    pub signal: u8,
    /// How many ended children the lead took over: it gets one `SIGCHLD`
    /// for each.
    pub orphans: usize,
}

/// The children a `wait4` waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Any,
    One(u32),
    Group(u32),
}

/// What a `wait4` finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// No child it could wait for (`ECHILD`).
    None,
    /// None of them has ended.
    Live,
    /// This one had, and its record is gone.
    Ended(u32, End),
}

/// The number of a crew's lead (design D8).
pub const LEAD: u32 = 1;

/// The last number a process may have: a positive `pid_t`.
const LAST: u32 = i32::MAX as u32;

/// The records of a crew. The lead is the first; the others are in the
/// order they were made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crew {
    all: Vec<Process>,
    /// The number of the next process: none is used again.
    next: u32,
}

impl Crew {
    /// The crew of cell `cell` alone, leader of a group and a session.
    pub fn new(cell: u32) -> Result<Self, Refused> {
        let mut all = Vec::new();
        all.try_reserve(1).map_err(|_| Refused::NoMemory)?;
        all.push(Process {
            id: LEAD,
            cell,
            parent: 0,
            group: LEAD,
            session: LEAD,
            exit_signal: 0,
            execed: false,
            end: None,
        });
        Ok(Self {
            all,
            next: LEAD + 1,
        })
    }

    pub fn lead(&self) -> u32 {
        self.all[0].id
    }

    /// The processes beside the lead: the live ones, and those that ended
    /// and were not waited for.
    pub fn members(&self) -> usize {
        self.all.len() - 1
    }

    /// Every process, the lead first.
    pub fn iter(&self) -> impl Iterator<Item = &Process> {
        self.all.iter()
    }

    pub fn get(&self, id: u32) -> Option<&Process> {
        self.all.iter().find(|p| p.id == id)
    }

    /// The process that is cell `cell`.
    pub fn of_cell(&self, cell: u32) -> Option<&Process> {
        self.all.iter().find(|p| p.cell == cell)
    }

    fn get_mut(&mut self, id: u32) -> Result<&mut Process, Refused> {
        (self.all.iter_mut().find(|p| p.id == id)).ok_or(Refused::NoProcess)
    }

    /// Live process `parent` gets a child, cell `cell`, in its own group and
    /// session; returns its number. The crew then has `room` members at most.
    pub fn fork(
        &mut self,
        parent: u32,
        cell: u32,
        exit_signal: u8,
        room: usize,
    ) -> Result<u32, Refused> {
        let live = self.get(parent).filter(|p| p.end.is_none());
        let from = *live.ok_or(Refused::NoProcess)?;
        if self.members() >= room || self.next > LAST {
            return Err(Refused::Full);
        }
        self.all.try_reserve(1).map_err(|_| Refused::NoMemory)?;
        let id = self.next;
        self.next += 1;
        self.all.push(Process {
            id,
            cell,
            parent,
            exit_signal,
            execed: false,
            ..from
        });
        Ok(id)
    }

    /// Process `id`, the last one made, could not be made after all. Its
    /// number goes with it.
    pub fn unmake(&mut self, id: u32) {
        let last = self.all.pop();
        debug_assert_eq!(last.map(|p| p.id), Some(id));
    }

    /// The lead is cell `cell` from now on: it was suspended, and resumed.
    pub fn lead_is(&mut self, cell: u32) {
        self.all[0].cell = cell;
    }

    /// Process `id` runs another program.
    pub fn execed(&mut self, id: u32) {
        if let Ok(p) = self.get_mut(id) {
            p.execed = true;
        }
    }

    /// Live process `id`, not the lead (whose end is the crew's), ended:
    /// the lead takes over its children, and it waits for its parent. One
    /// whose parent has `no_wait` (`SIGCHLD` ignored, or `SA_NOCLDWAIT`) is
    /// gone at once.
    pub fn end(&mut self, id: u32, end: End, no_wait: impl Fn(u32) -> bool) -> Option<Told> {
        let lead = self.lead();
        let ended = self.get_mut(id).ok().filter(|p| p.end.is_none())?;
        debug_assert_ne!(id, lead, "the crew ends with its lead");
        ended.end = Some(end);
        let mut told = Told {
            parent: ended.parent,
            signal: ended.exit_signal,
            orphans: 0,
        };
        let gone = |p: &Process| p.exit_signal == SIGCHLD && no_wait(p.parent);
        self.all.retain_mut(|p| {
            let mut new = p.id == id;
            if p.parent == id {
                // As on Linux: whatever its parent asked for, it now is a
                // child like any other.
                (p.parent, p.exit_signal) = (lead, SIGCHLD);
                new = p.end.is_some();
                told.orphans += usize::from(new);
            }
            !(new && gone(p))
        });
        Some(told)
    }

    /// `wait4` by `parent`: the first child of `which` that ended, whose
    /// record goes.
    pub fn wait(&mut self, parent: u32, which: Which) -> Found {
        let mut found = Found::None;
        for (i, p) in self.all.iter().enumerate() {
            let named = match which {
                Which::Any => true,
                Which::One(id) => p.id == id,
                Which::Group(group) => p.group == group,
            };
            if p.parent != parent || !named {
                continue;
            }
            if let Some(end) = p.end {
                let id = p.id;
                self.all.remove(i);
                return Found::Ended(id, end);
            }
            found = Found::Live;
        }
        found
    }

    /// `setpgid(id, group)` by `caller`, a 0 standing for the caller and
    /// for the process's own number.
    pub fn set_group(&mut self, caller: u32, id: u32, group: u32) -> Result<(), Refused> {
        let id = if id == 0 { caller } else { id };
        let group = if group == 0 { id } else { group };
        let session = self.get(caller).ok_or(Refused::NoProcess)?.session;
        let p = *self.get(id).ok_or(Refused::NoProcess)?;
        if p.parent == caller {
            if p.session != session {
                return Err(Refused::NotAllowed);
            }
            if p.execed {
                return Err(Refused::Execed);
            }
        } else if id != caller {
            return Err(Refused::NoProcess);
        }
        let exists = |g| self.iter().any(|o| o.group == g && o.session == session);
        if p.session == id || (group != id && !exists(group)) {
            return Err(Refused::NotAllowed);
        }
        self.get_mut(id)?.group = group;
        Ok(())
    }

    /// `setsid` by `caller`: leader of a new session and of a new group in
    /// it, unless there is a group with its number.
    pub fn new_session(&mut self, caller: u32) -> Result<(), Refused> {
        if self.iter().any(|p| p.group == caller) {
            return Err(Refused::NotAllowed);
        }
        let p = self.get_mut(caller)?;
        (p.group, p.session) = (caller, caller);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use proptest::prelude::*;

    /// The lead's cell.
    const CELL: u32 = 7;
    const ROOM: usize = 6;
    const DONE: End = End {
        how: How::Exited(3),
        cpu_ns: 5,
    };

    /// A crew whose lead has the first of `chain` as its child, which has
    /// the second, and so on.
    fn crew(chain: &[u32]) -> Crew {
        let mut crew = Crew::new(CELL).unwrap();
        let mut parent = LEAD;
        for &id in chain {
            assert_eq!(crew.fork(parent, 10 * id, SIGCHLD, ROOM), Ok(id));
            parent = id;
        }
        crew
    }

    #[test]
    fn statuses_are_as_linux_encodes_them() {
        for (how, status) in [
            (How::Exited(0), 0),
            (How::Exited(3), 0x300),
            (How::Exited(-1), 0xff00),
            (How::Exited(0x1234), 0x3400),
            (How::Signaled(9), 9),
            (How::Signaled(64), 64),
        ] {
            assert_eq!(how.status(), status, "{how:?}");
        }
    }

    #[test]
    fn a_parent_waits_for_its_own_children() {
        let mut c = crew(&[2, 3]);
        c.fork(LEAD, 0, 0, ROOM).unwrap();
        assert_eq!(c.wait(LEAD, Which::Any), Found::Live);
        assert_eq!(c.wait(3, Which::Any), Found::None);
        assert_eq!(c.wait(LEAD, Which::One(3)), Found::None, "a grandchild");
        let told = |parent, signal, orphans| {
            Some(Told {
                parent,
                signal,
                orphans,
            })
        };
        assert_eq!(c.end(4, DONE, |_| false), told(LEAD, 0, 0));
        assert_eq!(c.end(4, DONE, |_| false), None, "it had ended");
        assert_eq!(c.fork(4, 0, 0, ROOM), Err(Refused::NoProcess));
        assert_eq!(c.wait(LEAD, Which::One(2)), Found::Live);
        assert_eq!(c.members(), 3, "it keeps its place until waited for");
        assert_eq!(c.wait(LEAD, Which::One(4)), Found::Ended(4, DONE));
        assert_eq!(c.wait(LEAD, Which::One(4)), Found::None);
        // The lead takes over a child that ended before its parent, and one
        // that is live.
        c.fork(2, 0, 0, ROOM).unwrap();
        assert_eq!(c.end(3, DONE, |_| false), told(2, SIGCHLD, 0));
        assert_eq!(c.end(2, DONE, |_| false), told(LEAD, SIGCHLD, 1));
        assert_eq!(c.wait(LEAD, Which::One(3)), Found::Ended(3, DONE));
        assert_eq!(c.wait(LEAD, Which::One(5)), Found::Live);
        assert_eq!(c.end(5, DONE, |_| false), told(LEAD, SIGCHLD, 0));
    }

    #[test]
    fn who_does_not_wait_keeps_no_ended_child() {
        let mut c = crew(&[2, 3, 4]);
        // Process 2 ignores `SIGCHLD`; it is told all the same.
        let told = c.end(3, DONE, |p| p == 2).unwrap();
        assert_eq!((told.parent, told.signal), (2, SIGCHLD));
        assert_eq!(c.wait(2, Which::Any), Found::None);
        assert_eq!(c.get(4).unwrap().parent, LEAD);
        // One with another exit signal stays; the lead's rule holds for the
        // ended children it takes over.
        c.fork(2, 0, 0, ROOM).unwrap();
        c.end(5, DONE, |p| p == 2);
        assert_eq!(c.get(5).unwrap().end, Some(DONE));
        let told = c.end(2, DONE, |p| p == LEAD).unwrap();
        assert_eq!((told.parent, told.orphans), (LEAD, 1));
        assert!(c.iter().map(|p| p.id).eq([LEAD, 4]));
    }

    #[test]
    fn a_full_crew_forks_again_once_a_child_is_waited_for() {
        let mut c = crew(&[2, 3]);
        assert_eq!(c.fork(LEAD, 0, SIGCHLD, 2), Err(Refused::Full));
        c.end(3, DONE, |_| false);
        assert_eq!(c.fork(LEAD, 0, SIGCHLD, 2), Err(Refused::Full));
        assert_eq!(c.wait(2, Which::Any), Found::Ended(3, DONE));
        assert_eq!(c.fork(LEAD, 0, SIGCHLD, 2), Ok(4));
    }

    #[test]
    fn groups_and_sessions_follow_linux() {
        use Refused::*;
        let mut c = crew(&[2, 3]);
        let of = |c: &Crew, id| c.get(id).map(|p| (p.group, p.session)).unwrap();
        assert_eq!(of(&c, 3), (LEAD, LEAD), "its parent's");
        assert_eq!(c.set_group(LEAD, 0, 0), Err(NotAllowed), "a session leader");
        assert_eq!(c.set_group(LEAD, 3, 0), Err(NoProcess), "a grandchild");
        assert_eq!(c.set_group(3, 2, 0), Err(NoProcess), "its parent");
        assert_eq!(c.set_group(2, 3, 2), Err(NotAllowed), "no such group");
        assert_eq!(c.set_group(LEAD, 2, 0), Ok(()));
        assert_eq!(c.set_group(2, 3, 2), Ok(()));
        assert_eq!((of(&c, 2), of(&c, 3)), ((2, LEAD), (2, LEAD)));
        c.end(3, DONE, |_| false);
        assert_eq!(c.wait(2, Which::Group(LEAD)), Found::None);
        assert_eq!(c.wait(2, Which::Group(2)), Found::Ended(3, DONE));

        assert_eq!(c.new_session(2), Err(NotAllowed), "a group's leader");
        c.fork(2, 0, SIGCHLD, ROOM).unwrap();
        assert_eq!(c.new_session(4), Ok(()));
        assert_eq!(of(&c, 4), (4, 4));
        assert_eq!(c.set_group(2, 4, 2), Err(NotAllowed), "another session");
        c.fork(4, 0, SIGCHLD, ROOM).unwrap();
        assert_eq!(c.set_group(5, 0, 2), Err(NotAllowed), "its group");
        c.execed(5);
        assert_eq!(c.set_group(4, 5, 0), Err(Execed));
        assert_eq!(c.set_group(5, 0, 0), Ok(()), "it may itself");
        // A group outlives its leader, whose number stays taken.
        c.set_group(LEAD, 2, LEAD).unwrap();
        c.fork(4, 0, SIGCHLD, ROOM).unwrap();
        c.set_group(6, 0, 5).unwrap();
        c.end(5, DONE, |_| true);
        assert_eq!(of(&c, 6), (5, 4));
    }

    /// Design D8 of `add-cell-processes`: the lead is 1, the others count up
    /// from 2, and none is used again, also once there are no more.
    #[test]
    fn numbers_do_not_wrap() {
        let mut c = crew(&[2, 3]);
        assert_eq!((c.lead(), c.get(LEAD).unwrap().cell), (LEAD, CELL));
        assert_eq!(c.of_cell(30).unwrap().id, 3);
        c.end(3, DONE, |_| true);
        assert_eq!(c.fork(2, 40, 0, ROOM), Ok(4));
        c.next = LAST;
        assert_eq!(c.fork(2, 50, SIGCHLD, ROOM), Ok(i32::MAX as u32));
        c.end(LAST, DONE, |_| true);
        assert_eq!(c.fork(2, 60, 0, ROOM), Err(Refused::Full));
        assert_eq!(c.members(), 2);
    }

    #[derive(Debug, Clone, Copy)]
    enum Op {
        Fork(usize, u8),
        End(usize),
        Wait(usize),
        Ignore(usize),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (any::<usize>(), prop_oneof![Just(SIGCHLD), Just(0)]).prop_map(|(p, s)| Op::Fork(p, s)),
            any::<usize>().prop_map(Op::End),
            any::<usize>().prop_map(Op::Wait),
            any::<usize>().prop_map(Op::Ignore),
        ]
    }

    proptest! {
        /// After any forks, ends and waits (design D7): the members are
        /// within the limit, every parent is live, and each end is told once
        /// and reported once, unless the parent does not wait.
        #[test]
        fn every_end_is_reported_once(ops in proptest::collection::vec(op(), 0..200)) {
            let mut c = Crew::new(CELL).unwrap();
            let mut next = LEAD;
            let mut ignore = alloc::vec::Vec::new();
            // Ended processes, and whether they were reported.
            let mut ended = BTreeMap::new();
            for op in ops {
                let live: Vec<u32> = (c.iter().filter(|p| p.end.is_none())).map(|p| p.id).collect();
                let pick = |i: usize| live[i % live.len()];
                match op {
                    Op::Fork(p, signal) => {
                        let full = c.members() == ROOM;
                        next += u32::from(!full);
                        let made = c.fork(pick(p), 10 * next, signal, ROOM);
                        prop_assert_eq!(made, if full { Err(Refused::Full) } else { Ok(next) });
                    }
                    Op::End(p) if pick(p) != LEAD => {
                        let id = pick(p);
                        let was = c.clone();
                        let end = End { how: How::Exited(id as i32), cpu_ns: id.into() };
                        let told = c.end(id, end, |p| ignore.contains(&p)).unwrap();
                        prop_assert_eq!(told.parent, was.get(id).unwrap().parent);
                        let orphans = was.iter().filter(|p| p.parent == id && p.end.is_some());
                        prop_assert_eq!(told.orphans, orphans.count());
                        prop_assert_eq!(ended.insert(id, false), None);
                        // Those nobody waits for count as reported.
                        for p in was.iter().filter(|p| c.get(p.id).is_none()) {
                            let parent = if p.parent == id { LEAD } else { p.parent };
                            prop_assert!(ignore.contains(&parent));
                            prop_assert_eq!(ended.insert(p.id, true), Some(false));
                        }
                    }
                    Op::Wait(p) => {
                        let has = |ended: bool| {
                            let mine = |o: &&Process| o.parent == pick(p);
                            c.iter().filter(mine).any(|o| o.end.is_some() == ended)
                        };
                        let expected = (has(true), has(false));
                        match c.wait(pick(p), Which::Any) {
                            Found::Ended(id, end) => {
                                prop_assert!(expected.0);
                                prop_assert_eq!(end.how.status(), (id as i32 & 0xff) << 8);
                                prop_assert_eq!(ended.insert(id, true), Some(false));
                            }
                            Found::Live => prop_assert_eq!(expected, (false, true)),
                            Found::None => prop_assert_eq!(expected, (false, false)),
                        }
                    }
                    Op::Ignore(p) => ignore.push(pick(p)),
                    Op::End(_) => {}
                }
                prop_assert!(c.members() <= ROOM);
                prop_assert_eq!(c.lead(), LEAD);
                for p in c.iter().skip(1) {
                    let parent = c.get(p.parent);
                    prop_assert!(parent.is_some_and(|p| p.end.is_none()), "{:?}", p);
                    // What ended is here exactly while it is not reported.
                    prop_assert_eq!(ended.get(&p.id), p.end.map(|_| &false));
                }
                let kept = ended.values().filter(|&&reported| !reported).count();
                prop_assert_eq!(kept, c.iter().filter(|p| p.end.is_some()).count());
            }
        }
    }
}
