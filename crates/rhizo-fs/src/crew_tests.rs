//! The files of a crew against a model of Linux's open files.

use super::tests::RDONLY;
use super::*;
use proptest::prelude::*;
use std::collections::BTreeMap as Map;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

impl CrewLock for Mutex<Crew> {
    fn with<R>(&self, f: impl FnOnce(&mut Crew) -> R) -> R {
        f(&mut self.lock().unwrap())
    }

    fn into_inner(self) -> Crew {
        Mutex::into_inner(self).unwrap()
    }
}

const CREATE: OpenFlags = OpenFlags {
    write: true,
    create: true,
    ..RDONLY
};

type Member = Process<Mutex<Crew>>;

fn lead(fs: Fs) -> Member {
    Process::first(fs, Mutex::new)
}

/// What a call lets go of is released before it ends, by its process: no
/// other finds it.
#[test]
fn a_process_releases_what_it_let_go_of() {
    let mut first = lead(Fs::new());
    let s = first.on(|t| t.socket_fd(7, false, false)).unwrap();
    let mut second = fork(&mut first);
    first.on(|t| t.close(s)).unwrap();
    second.on(|t| t.close(s)).unwrap();
    assert!(!first.look(|t| t.has_released()));
    assert_eq!(second.on(|t| t.take_released()), [7]);
}

/// A child, with a number no other has.
fn fork(p: &mut Member) -> Member {
    static NEXT: AtomicU32 = AtomicU32::new(2);
    p.fork(NEXT.fetch_add(1, Relaxed)).unwrap()
}

fn read(p: &mut Member, fd: Fd, n: usize) -> Result<Vec<u8>> {
    let mut out = vec![0; n];
    let got = p.on(|fs| fs.read(fd, &mut out, None))?;
    out.truncate(got);
    Ok(out)
}

/// What a pipe gives: its bytes, `Again` when it is empty, nothing at its end.
fn read_pipe(p: &mut Member, fd: Fd) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    p.on(|fs| {
        fs.read_pipe(fd, 100, &mut |piece| {
            out.extend_from_slice(piece);
            true
        })
    })?;
    Ok(out)
}

fn ends(mut p: Member) -> Option<Fs> {
    p.close_all().unwrap();
    p.leave()
}

#[test]
fn a_fork_reads_and_writes_on_at_one_offset() {
    let mut a = lead(Fs::new());
    let fd = a.on(|fs| fs.open(None, b"/out", CREATE, 2)).unwrap();
    a.on(|fs| fs.write(fd, b"a", None)).unwrap();
    let mut b = fork(&mut a);
    b.on(|fs| fs.write(fd, b"b", None)).unwrap();
    a.on(|fs| fs.write(fd, b"c", None)).unwrap();
    b.on(|fs| fs.seek(fd, 0, Whence::Set)).unwrap();
    assert_eq!(read(&mut a, fd, 9).unwrap(), b"abc");
    assert_eq!(read(&mut b, fd, 9).unwrap(), b"");
}

#[test]
fn a_pipe_ends_when_the_last_process_closes_it() {
    let mut a = lead(Fs::new());
    let (r, w) = a.on(|fs| fs.pipe(false, false)).unwrap();
    let mut b = fork(&mut a);
    a.on(|fs| fs.close(w)).unwrap();
    b.on(|fs| fs.write_pipe(w, b"hi")).unwrap();
    assert_eq!(read_pipe(&mut a, r).unwrap(), b"hi");
    assert_eq!(read_pipe(&mut a, r), Err(Error::Again), "b may write");
    assert!(ends(b).is_none(), "a goes on");
    assert_eq!(read_pipe(&mut a, r).unwrap(), b"", "nobody may");
}

/// Of a piece that is done, one that is refused and one after which the
/// process ends, each process has its own half back.
#[test]
fn each_has_its_own_half_back() {
    let mut a = lead(Fs::new());
    a.on(|fs| fs.mkdir(None, b"/a")).unwrap();
    let mut b = fork(&mut a);
    a.on(|fs| fs.chdir(b"/a")).unwrap();
    let fd = a.on(|fs| fs.open(None, b"f", CREATE, 2)).unwrap();
    let state = |p: &mut Member| p.on(|fs| (fs.getcwd().unwrap(), fs.kind(fd)));
    assert_eq!(state(&mut a), (b"/a".to_vec(), Ok(Kind::File)));
    assert_eq!(state(&mut b), (b"/".to_vec(), Err(Error::BadFd)));

    // Refused, and part of it done before.
    let refused = b.on(|fs| {
        fs.chdir(b"/a")?;
        fs.open(None, b"none", RDONLY, 0)
    });
    assert_eq!(refused, Err(Error::NotFound));
    assert_eq!(state(&mut b), (b"/a".to_vec(), Err(Error::BadFd)));
    assert_eq!(state(&mut a), (b"/a".to_vec(), Ok(Kind::File)));

    assert!(ends(b).is_none());
    assert_eq!(state(&mut a), (b"/a".to_vec(), Ok(Kind::File)));
    let mut fs = ends(a).expect("the last one has the files");
    assert_eq!(fs.descs.iter().flatten().count(), 0);
    let f = fs.open(None, b"/a/f", RDONLY, 0);
    assert!(f.is_err(), "it has no descriptors to give");
}

/// A process that works in a live view and one forked from it each keep
/// their place when the other leaves or ends.
#[test]
fn a_fork_works_in_the_view_its_parent_does() {
    let mut owner = Fs::new();
    owner.mkdir(None, b"/work").unwrap();
    owner.mkdir(None, b"/work/in").unwrap();
    let volume = owner.share(b"/work", view_tests::lock).unwrap();
    let mut fs = Fs::new();
    fs.mount_live(b"/v", &volume, true).unwrap();
    fs.chdir(b"/v/in").unwrap();
    let mut a = lead(fs);
    let mut b = fork(&mut a);
    a.on(|fs| fs.chdir(b"/")).unwrap();
    let f = b.on(|fs| fs.open(None, b"f", CREATE, 2)).unwrap();
    b.on(|fs| fs.write(f, b"hi", None)).unwrap();
    assert_eq!(b.on(|fs| fs.getcwd()).unwrap(), b"/v/in");
    let mut c = fork(&mut b);
    assert!(ends(b).is_none());
    assert_eq!(c.on(|fs| fs.getcwd()).unwrap(), b"/v/in");
    assert_eq!(c.on(|fs| fs.stat(None, b"f")).unwrap().size, 2);
}

/// What a description of the model is open on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum On {
    File {
        file: usize,
        at: usize,
        append: bool,
    },
    Pipe {
        pipe: usize,
        write: bool,
    },
}

/// Linux's open files: descriptions that end with their last descriptor,
/// and each process's descriptors.
#[derive(Debug, Default)]
struct Model {
    files: [Vec<u8>; 2],
    pipes: Vec<Vec<u8>>,
    open: Vec<On>,
    procs: Vec<Option<Map<Fd, (usize, bool)>>>,
}

impl Model {
    fn holds(&self, on: impl Fn(&On) -> bool) -> bool {
        let fds = self.procs.iter().flatten().flat_map(|p| p.values());
        fds.into_iter().any(|&(d, _)| on(&self.open[d]))
    }

    fn give(&mut self, p: usize, d: usize) -> Fd {
        let fds = self.procs[p].as_mut().unwrap();
        let fd = (0..).find(|fd| !fds.contains_key(fd)).unwrap();
        fds.insert(fd, (d, false));
        fd
    }

    fn open(&mut self, p: usize, on: On) -> Fd {
        self.open.push(on);
        self.give(p, self.open.len() - 1)
    }

    fn at(&self, p: usize, fd: Fd) -> Result<usize> {
        let fds = self.procs[p].as_ref().unwrap();
        fds.get(&fd).map(|&(d, _)| d).ok_or(Error::BadFd)
    }

    fn read(&mut self, p: usize, fd: Fd, n: usize) -> Result<Vec<u8>> {
        let d = self.at(p, fd)?;
        match self.open[d] {
            On::File {
                file, ref mut at, ..
            } => {
                let from = &self.files[file][(*at).min(self.files[file].len())..];
                let got = from[..n.min(from.len())].to_vec();
                *at += got.len();
                Ok(got)
            }
            On::Pipe { write: true, .. } => Err(Error::BadFd),
            On::Pipe { pipe, .. } if self.pipes[pipe].is_empty() => {
                match self.holds(|&on| on == On::Pipe { pipe, write: true }) {
                    true => Err(Error::Again),
                    false => Ok(Vec::new()),
                }
            }
            On::Pipe { pipe, .. } => {
                let n = n.min(self.pipes[pipe].len());
                Ok(self.pipes[pipe].drain(..n).collect())
            }
        }
    }

    fn write(&mut self, p: usize, fd: Fd, bytes: &[u8]) -> Result<usize> {
        let d = self.at(p, fd)?;
        match self.open[d] {
            On::File {
                file,
                ref mut at,
                append,
            } => {
                let data = &mut self.files[file];
                if append {
                    *at = data.len();
                }
                data.resize(data.len().max(*at + bytes.len()), 0);
                data[*at..*at + bytes.len()].copy_from_slice(bytes);
                *at += bytes.len();
            }
            On::Pipe { write: false, .. } => return Err(Error::BadFd),
            On::Pipe { pipe, .. } => {
                if !self.holds(|&on| on == On::Pipe { pipe, write: false }) {
                    return Err(Error::Pipe);
                }
                self.pipes[pipe].extend(bytes);
            }
        }
        Ok(bytes.len())
    }
}

#[derive(Debug, Clone)]
enum Op {
    Open { file: usize, append: bool },
    Pipe,
    Read(Fd, usize),
    Write(Fd, usize),
    Seek(Fd, usize),
    Dup(Fd),
    DupTo(Fd, Fd),
    Close(Fd),
    CloseRange(Fd, Fd),
    Mark(Fd),
    Exec,
    Fork,
    End,
}

fn op() -> impl Strategy<Value = Op> {
    let fd = || 0..8 as Fd;
    prop_oneof![
        2 => (0..2usize, any::<bool>()).prop_map(|(file, append)| Op::Open { file, append }),
        1 => Just(Op::Pipe),
        4 => (fd(), 0..9usize).prop_map(|(fd, n)| Op::Read(fd, n)),
        4 => (fd(), 1..9usize).prop_map(|(fd, n)| Op::Write(fd, n)),
        1 => (fd(), 0..20usize).prop_map(|(fd, at)| Op::Seek(fd, at)),
        1 => fd().prop_map(Op::Dup),
        1 => (fd(), fd()).prop_map(|(a, b)| Op::DupTo(a, b)),
        2 => fd().prop_map(Op::Close),
        1 => (fd(), fd()).prop_map(|(a, b)| Op::CloseRange(a, b)),
        1 => fd().prop_map(Op::Mark),
        1 => Just(Op::Exec),
        2 => Just(Op::Fork),
        1 => Just(Op::End),
    ]
}

const NAMES: [&[u8]; 2] = [b"/0", b"/1"];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// Any calls of any processes of a crew do what Linux's would, and what
    /// is open is always what their descriptors name.
    #[test]
    fn a_crew_has_the_open_files_linux_has(
        ops in prop::collection::vec((0..4usize, op()), 1..80)
    ) {
        let mut fs = Fs::new();
        for name in NAMES {
            let fd = fs.open(None, name, CREATE, 2).unwrap();
            fs.close(fd).unwrap();
        }
        let fd = fs.open(None, b"/program", CREATE, 2).unwrap();
        let program = fs.held_fd(fd).unwrap();
        fs.close_range(0, 3).unwrap();
        let mut procs = vec![Some(lead(fs))];
        let mut m = Model { procs: vec![Some(Map::new())], ..Model::default() };
        for (step, (who, op)) in ops.into_iter().enumerate() {
            let there: Vec<usize> = (0..procs.len()).filter(|&i| procs[i].is_some()).collect();
            let Some(&p) = there.get(who % there.len().max(1)) else { break };
            let me = procs[p].as_mut().unwrap();
            match op {
                Op::Open { file, append } => {
                    let how = OpenFlags { append, ..CREATE };
                    let access = if append { 2 | O_APPEND_FLAG } else { 2 };
                    let got = me.on(|fs| fs.open(None, NAMES[file], how, access));
                    prop_assert_eq!(got, Ok(m.open(p, On::File { file, at: 0, append })));
                }
                Op::Pipe => {
                    let got = me.on(|fs| fs.pipe(true, false));
                    m.pipes.push(Vec::new());
                    let pipe = m.pipes.len() - 1;
                    let r = m.open(p, On::Pipe { pipe, write: false });
                    let w = m.open(p, On::Pipe { pipe, write: true });
                    prop_assert_eq!(got, Ok((r, w)));
                }
                Op::Read(fd, n) => {
                    let pipe = me.on(|fs| fs.kind(fd)) == Ok(Kind::Pipe);
                    let n = if pipe { 100 } else { n };
                    let got = if pipe { read_pipe(me, fd) } else { read(me, fd, n) };
                    prop_assert_eq!(got, m.read(p, fd, n));
                }
                Op::Write(fd, n) => {
                    let bytes = vec![step as u8; n];
                    let got = me.on(|fs| match fs.kind(fd)? {
                        Kind::Pipe => fs.write_pipe(fd, &bytes),
                        _ => fs.write(fd, &bytes, None),
                    });
                    prop_assert_eq!(got, m.write(p, fd, &bytes));
                }
                Op::Seek(fd, to) => {
                    if let Ok(d) = m.at(p, fd) && let On::File { at, .. } = &mut m.open[d] {
                        *at = to;
                        let got = me.on(|fs| fs.seek(fd, to as i64, Whence::Set));
                        prop_assert_eq!(got, Ok(to as u64));
                    }
                }
                Op::Dup(fd) => {
                    let got = me.on(|fs| fs.dup(fd, 0, false, false));
                    prop_assert_eq!(got, m.at(p, fd).map(|d| m.give(p, d)));
                }
                Op::DupTo(fd, to) => {
                    let got = me.on(|fs| fs.dup(fd, to, true, false));
                    let d = m.at(p, fd);
                    if let Ok(d) = d && fd != to {
                        m.procs[p].as_mut().unwrap().insert(to, (d, false));
                    }
                    prop_assert_eq!(got, d.map(|_| to));
                }
                Op::Close(fd) => {
                    let got = me.on(|fs| fs.close(fd));
                    let gone = m.procs[p].as_mut().unwrap().remove(&fd);
                    prop_assert_eq!(got, gone.map(|_| ()).ok_or(Error::BadFd));
                }
                Op::CloseRange(a, b) => {
                    me.on(|fs| fs.close_range(a, b)).unwrap();
                    m.procs[p].as_mut().unwrap().retain(|fd, _| !(a..=b).contains(fd));
                }
                Op::Mark(fd) => {
                    let got = me.on(|fs| fs.cloexec(fd, Some(true))).map(|_| ());
                    let there = m.procs[p].as_mut().unwrap().get_mut(&fd);
                    prop_assert_eq!(got, there.map(|f| f.1 = true).ok_or(Error::BadFd));
                }
                Op::Exec => {
                    me.on(|fs| fs.exec(&program)).unwrap();
                    m.procs[p].as_mut().unwrap().retain(|_, (_, marked)| !*marked);
                }
                Op::Fork if there.len() < 4 => {
                    let child = fork(me);
                    procs.push(Some(child));
                    let same = m.procs[p].clone();
                    m.procs.push(same);
                }
                Op::Fork => {}
                Op::End => {
                    let left = ends(procs[p].take().unwrap());
                    m.procs[p] = None;
                    prop_assert_eq!(left.is_some(), there.len() == 1);
                    if let Some(fs) = left {
                        prop_assert_eq!(fs.descs.iter().flatten().count(), 0);
                        prop_assert_eq!(fs.objects.iter().flatten().count(), 0);
                    }
                }
            }
            // One description for each the model holds, with as many
            // references as descriptors name it.
            let mut refs = Map::new();
            for (d, _) in m.procs.iter().flatten().flat_map(|p| p.values()) {
                *refs.entry(*d).or_insert(0) += 1;
            }
            let mut want: Vec<u32> = refs.into_values().collect();
            want.sort();
            if let Some(any) = procs.iter_mut().flatten().next() {
                let mut have = any.on(|fs| {
                    let named = fs.descs.iter().flatten().filter(|d| d.flags & PLACE == 0);
                    named.map(|d| d.refs).collect::<Vec<_>>()
                });
                have.sort();
                prop_assert_eq!(have, want);
            }
        }
    }
}

#[test]
fn of_two_that_leave_at_once_one_is_the_last() {
    for _ in 0..200 {
        let mut a = lead(Fs::new());
        let b = fork(&mut a);
        let last = std::thread::scope(|s| {
            let b = s.spawn(|| ends(b).is_some());
            let a = ends(a).is_some();
            (a, b.join().unwrap())
        });
        assert!(last.0 != last.1, "{last:?}");
    }
}

fn no_socket(_: u32) -> u32 {
    unreachable!("no sockets here")
}

/// The readable entries of `epfd`, by their data.
fn ready(p: &mut Member, epfd: Fd) -> Vec<u64> {
    p.on(|fs| {
        let list = fs.epoll_interests(epfd).unwrap().iter();
        let ready = list.filter(|e| fs.poll_listed(e, &no_socket, true) & 1 != 0);
        ready.map(|e| e.data).collect()
    })
}

/// An `epoll` instance and an event counter that is ready, listed in it.
fn listed(p: &mut Member) -> (Fd, Fd) {
    p.on(|fs| {
        let epfd = fs.epoll_create(false).unwrap();
        let event = fs.eventfd(1, false, false, false).unwrap();
        fs.epoll_ctl(epfd, EpollOp::Add, event, 1, 7).unwrap();
        (epfd, event)
    })
}

/// What one process of a crew closes is still in the list for the others,
/// and for itself; the entry goes with the description. A number that is
/// used again for another file is another entry.
#[test]
fn a_close_leaves_anothers_interest() {
    for how in 0..3 {
        let mut a = lead(Fs::new());
        let (epfd, event) = listed(&mut a);
        let mut b = fork(&mut a);
        b.on(|fs| match how {
            0 => fs.close(event),
            1 => fs.close_range(event, event),
            _ => {
                let other = fs.epoll_create(false).unwrap();
                fs.dup(other, event, true, false).map(|_| ())
            }
        })
        .unwrap();
        assert_eq!(ready(&mut a, epfd), [7], "{how}");
        assert_eq!(ready(&mut b, epfd), [7], "{how}");
        let ctl = |p: &mut Member, op, data| p.on(|fs| fs.epoll_ctl(epfd, op, event, 1, data));
        if how < 2 {
            assert_eq!(b.on(|fs| fs.eventfd(1, false, false, false)), Ok(event));
            assert_eq!(ctl(&mut b, EpollOp::Modify, 8), Err(Error::NotFound));
            assert_eq!(ctl(&mut b, EpollOp::Add, 8), Ok(()));
            assert_eq!(ctl(&mut a, EpollOp::Add, 9), Err(Error::Exists));
            assert_eq!(ready(&mut a, epfd), [7, 8]);
            b.on(|fs| fs.close(event)).unwrap();
        }
        a.on(|fs| fs.close(event)).unwrap();
        assert_eq!(ready(&mut b, epfd), [0; 0], "{how}: nobody has it open");
        assert_eq!(a.on(|fs| fs.interests), 0);
    }
}

/// Alone, a process that closes a number takes its interest away though it
/// has the description under another one, before a second process came and
/// after it went; with the second one there, it does not.
#[test]
fn an_epoll_list_of_one_then_two_then_one() {
    let mut a = lead(Fs::new());
    let again = |a: &mut Member| {
        let (epfd, event) = listed(a);
        a.on(|fs| fs.dup(event, 0, false, false)).unwrap();
        a.on(|fs| fs.close(event)).unwrap();
        ready(a, epfd).len()
    };
    assert_eq!(again(&mut a), 0, "alone");
    let b = fork(&mut a);
    assert_eq!(again(&mut a), 1, "of two");
    // The end of the other takes nothing of what stays open away.
    let (epfd, event) = listed(&mut a);
    let c = fork(&mut a);
    assert!(ends(b).is_none() && ends(c).is_none());
    assert_eq!(ready(&mut a, epfd), [7]);
    a.on(|fs| fs.dup(event, 0, false, false)).unwrap();
    a.on(|fs| fs.close(event)).unwrap();
    assert_eq!(ready(&mut a, epfd), [0; 0], "alone again");
    assert_eq!(again(&mut a), 0, "alone again");
}

/// A crew of one has the files that a cell which never was one would have.
#[test]
fn a_last_process_has_a_cells_files_back() {
    let work = |t: &mut Tables| {
        t.mkdir(None, b"/d")?;
        let f = t.open(None, b"/d/f", CREATE, 2)?;
        t.write(f, b"abc", None)?;
        t.chdir(b"/d")?;
        t.pipe(false, false)
    };
    let mut plain = Fs::new();
    work(&mut plain).unwrap();
    let mut a = lead(Fs::new());
    a.on(work).unwrap();
    let b = fork(&mut a);
    let a = Box::new(a).alone().expect_err("another is left");
    assert!(ends(b).is_none());
    let mut fs = a.alone().expect("the last");
    let seen = |fs: &Fs| (fs.getcwd().unwrap(), fs.stat(None, b"f").unwrap());
    assert_eq!(seen(&fs), seen(&plain));
    let open = |fs: &Fs| fs.descs.iter().flatten().count();
    assert_eq!(open(&fs), open(&plain), "nothing held for the others");
    let copy = fs.clone();
    fs.mkdir(None, b"/d/only").unwrap();
    assert!(copy.stat(None, b"/d/only").is_err(), "shared, and then not");
}

const WHOLE: Range = Range {
    first: 0,
    last: LAST,
    exclusive: true,
};

/// Its working directory is removed under a process as on Linux: nothing is
/// found or made there, and it goes once the process works elsewhere.
#[test]
fn a_directory_another_works_in() {
    for renamed in [false, true] {
        let mut a = lead(Fs::new());
        a.on(|fs| fs.mkdir(None, b"/d")).unwrap();
        a.on(|fs| fs.mkdir(None, b"/e")).unwrap();
        let mut b = fork(&mut a);
        b.on(|fs| fs.chdir(b"/d")).unwrap();
        let had = a.on(|fs| fs.inodes.iter().flatten().count());
        assert_eq!(
            b.on(|fs| fs.unlink(None, b"/d", true)),
            Err(Error::Busy),
            "its own, as today"
        );
        a.on(|fs| match renamed {
            true => fs.rename(None, b"/e", None, b"/d"),
            false => fs.unlink(None, b"/d", true),
        })
        .unwrap();
        // Whatever is made meanwhile does not take its place.
        a.on(|fs| fs.mkdir(None, b"/new")).unwrap();
        assert_eq!(b.on(|fs| fs.getcwd()), Err(Error::NotFound));
        assert!(b.on(|fs| fs.open(None, b"f", CREATE, 2)).is_err());
        assert!(b.on(|fs| fs.mkdir(None, b"in")).is_err());
        let here = b.on(|fs| fs.open(None, b".", RDONLY, 0)).unwrap();
        let mut names = 0;
        b.on(|fs| {
            fs.read_dir(here, |_| {
                names += 1;
                true
            })
        })
        .unwrap();
        assert!(names <= 2, "nothing is in it");
        b.on(|fs| fs.close(here)).unwrap();
        assert_eq!(b.on(|fs| fs.getcwd()), Err(Error::NotFound));
        b.on(|fs| fs.chdir(b"/new")).unwrap();
        assert_eq!(b.on(|fs| fs.getcwd()).unwrap(), b"/new");
        let left = a.on(|fs| fs.inodes.iter().flatten().count());
        assert_eq!(left, had, "the removed one went, a new one came");
    }
}

/// A view that comes over the directory another process works in, or goes
/// from under it, takes that process along.
#[test]
fn a_view_comes_and_goes_where_another_works() {
    let mut a = lead(Fs::new());
    a.on(|fs| fs.mkdir(None, b"/d")).unwrap();
    a.on(|fs| fs.mkdir(None, b"/d/in")).unwrap();
    let mut b = fork(&mut a);
    b.on(|fs| fs.chdir(b"/d/in")).unwrap();
    a.on(|fs| fs.chdir(b"/d")).unwrap();
    let volume = a.on(|fs| fs.share(b"/d", view_tests::lock)).unwrap();
    for (p, at) in [(&mut a, &b"/d"[..]), (&mut b, b"/d/in")] {
        assert_eq!(p.on(|fs| fs.getcwd()).unwrap(), at);
        p.on(|fs| fs.open(None, b"f", CREATE, 2)).unwrap();
    }
    assert!(a.on(|fs| fs.stat(None, b"/d/in/f")).is_ok(), "one tree");

    a.on(|fs| fs.mount_live(b"/v", &volume, true)).unwrap();
    b.on(|fs| fs.chdir(b"/v/in")).unwrap();
    a.on(|fs| fs.unmount(b"/v")).unwrap();
    for name in [b"/x", b"/y"] {
        a.on(|fs| fs.open(None, name, CREATE, 2)).unwrap();
    }
    assert_eq!(b.on(|fs| fs.getcwd()).unwrap(), b"/v");
    assert!(ends(b).is_none());
    let left = ends(a).expect("the last");
    assert_eq!(left.descs.iter().flatten().count(), 0);
    let open = &left.views().unwrap().open;
    assert!(open.iter().all(Option::is_none), "no place left behind");
}

/// So does one that loses what it had open there, with the locks on the
/// directory or as the cell is parked.
#[test]
fn a_place_in_a_view_is_never_lost() {
    let ways: [fn(&mut Tables); 2] = [|fs| fs.lose_locks(None), |fs| drop(fs.park())];
    for lost in ways {
        let mut owner = Fs::new();
        owner.mkdir(None, b"/work").unwrap();
        owner.mkdir(None, b"/work/d").unwrap();
        let volume = owner.share(b"/work", view_tests::lock).unwrap();
        let mut fs = Fs::new();
        fs.mount_live(b"/v", &volume, true).unwrap();
        let mut a = lead(fs);
        let mut b = fork(&mut a);
        b.on(|fs| fs.chdir(b"/v/d")).unwrap();
        let dir = a.on(|fs| fs.open(None, b"/v/d", OpenFlags::default(), 0));
        let dir = dir.unwrap();
        let mut range = WHOLE;
        range.exclusive = false;
        a.on(|fs| fs.lock(dir, Holder::Process, range, (5, false)))
            .unwrap();
        a.on(lost);
        assert_eq!(a.on(|fs| fs.fstat(dir)).err(), Some(Error::Io));
        assert_eq!(b.on(|fs| fs.getcwd()).unwrap(), b"/v");
        assert_eq!(a.on(|fs| fs.getcwd()).unwrap(), b"/");
        assert!(ends(b).is_none());
        ends(a).expect("the last");
    }
}

/// The file another process runs cannot be written or emptied, and stays
/// without its name, until that process runs another or ends.
#[test]
fn a_program_another_runs_is_not_written() {
    let mut fs = Fs::new();
    fs.put_file(b"/prog", b"PROGRAM").unwrap();
    fs.put_file(b"/other", b"OTHER").unwrap();
    for exec in [true, false] {
        let mut a = lead({
            let mut own = fs.clone();
            own.own();
            own.own.room = u64::MAX;
            own
        });
        let mut b = fork(&mut a);
        b.on(|fs| {
            let file = fs.held_file(None, b"/prog").unwrap();
            fs.exec(&file)
        })
        .unwrap();
        let write = |p: &mut Member| p.on(|fs| fs.open(None, b"/prog", CREATE, 2));
        assert_eq!(write(&mut a), Err(Error::TextBusy));
        let named = a.on(|fs| fs.data_bytes());
        a.on(|fs| fs.unlink(None, b"/prog", false)).unwrap();
        a.on(|fs| fs.put_file(b"/prog", b"new")).unwrap();
        assert!(write(&mut a).is_ok(), "another file");
        assert_eq!(a.on(|fs| fs.data_bytes()), named + BLOCK as u64);
        let fd = b.on(|fs| fs.open_program(0)).unwrap();
        assert_eq!(read(&mut b, fd, 9).unwrap(), b"PROGRAM");
        b.on(|fs| fs.close(fd)).unwrap();
        if exec {
            b.on(|fs| {
                let file = fs.held_file(None, b"/other").unwrap();
                fs.exec(&file)
            })
            .unwrap();
        } else {
            assert!(ends(b).is_none());
        }
        assert_eq!(a.on(|fs| fs.data_bytes()), named, "it went");
    }
}

/// A record lock is one process's: a child does not have its parent's, and
/// neither the close of a file nor the end of one lets go of another's. On
/// the cell's own files and in a volume.
#[test]
fn a_record_lock_is_one_processes() {
    let mut owner = Fs::new();
    owner.mkdir(None, b"/work").unwrap();
    let volume = owner.share(b"/work", view_tests::lock).unwrap();
    for path in [&b"/f"[..], b"/v/f"] {
        let mut fs = Fs::new();
        fs.mount_live(b"/v", &volume, true).unwrap();
        let mut a = lead(fs);
        let fd = a.on(|fs| fs.open(None, path, CREATE, 2)).unwrap();
        let lock = |p: &mut Member| p.on(|fs| fs.lock(fd, Holder::Process, WHOLE, (5, false)));
        assert_eq!(lock(&mut a), Ok(()), "alone");
        let mut b = fork(&mut a);
        assert_eq!(lock(&mut b), Err(Error::Again), "not the child's");
        assert_eq!(lock(&mut a), Ok(()), "still the parent's");
        let held = b
            .on(|fs| fs.lock_on(fd, Holder::Process, WHOLE, 5))
            .unwrap();
        assert_eq!(
            held.map(|h| (h.holder, h.elsewhere)),
            Some((Holder::Process, false))
        );
        b.on(|fs| fs.unlock(fd, Holder::Process, WHOLE, true, 5))
            .unwrap();
        let mut c = fork(&mut b);
        c.on(|fs| fs.close(fd)).unwrap();
        assert!(ends(c).is_none());
        assert_eq!(lock(&mut b), Err(Error::Again), "a has it");
        a.on(|fs| fs.close(fd)).unwrap();
        assert_eq!(lock(&mut b), Ok(()), "a's close let it go");
        let fd2 = a.on(|fs| fs.open(None, path, CREATE, 2)).unwrap();
        assert_eq!(fd2, fd);
        assert_eq!(lock(&mut a), Err(Error::Again), "b has it");
        assert!(ends(b).is_none());
        assert_eq!(lock(&mut a), Ok(()), "b's end let it go");
        assert!(ends(a).is_some());
    }
}

/// However its processes share them out, a crew has no more files open than
/// a cell of one; more numbers for the same ones it may have.
#[test]
fn a_crew_holds_the_files_of_one_cell() {
    let mut fs = Fs::new();
    fs.set_limits(16, 16);
    fs.close_range(0, 2).unwrap();
    let mut a = lead(fs);
    let file = |p: &mut Member| p.on(|fs| fs.open(None, b"/f", CREATE, 2));
    for _ in 0..10 {
        file(&mut a).unwrap();
    }
    let mut b = fork(&mut a);
    let mut c = fork(&mut a);
    assert!(a.on(|fs| fs.dup(0, 0, false, false)).is_ok());
    for _ in 0..3 {
        file(&mut b).unwrap();
        file(&mut c).unwrap();
    }
    for p in [&mut a, &mut b, &mut c] {
        let before = p.on(|fs| (fs.descs.iter().flatten().count(), fs.objects.len()));
        assert_eq!(file(p), Err(Error::TooManyOpen));
        assert_eq!(p.on(|fs| fs.pipe(false, false)), Err(Error::TooManyOpen));
        assert_eq!(p.on(|fs| fs.epoll_create(false)), Err(Error::TooManyOpen));
        assert_eq!(
            p.on(|fs| fs.open(None, b"/", RDONLY, 0)),
            Err(Error::TooManyOpen)
        );
        assert!(
            p.on(|fs| fs.dup(0, 0, false, false)).is_ok(),
            "no file more"
        );
        let after = p.on(|fs| (fs.descs.iter().flatten().count(), fs.objects.len()));
        assert_eq!(after, before, "nothing left of what was refused");
    }
    assert_eq!(Error::TooManyOpen.errno(), 23);
    b.on(|fs| fs.close(10)).unwrap();
    file(&mut a).unwrap();
    assert!(ends(b).is_none() && ends(c).is_none());
    for _ in 0..3 {
        file(&mut a).unwrap();
    }
    assert_eq!(file(&mut a), Err(Error::TooManyFiles), "alone, its numbers");
}

/// A process waits for what another does, is told of it once, and misses no
/// change between its look and its wait.
#[test]
fn a_change_wakes_those_that_wait() {
    let mut a = lead(Fs::new());
    let (r, w) = a.on(|fs| fs.pipe(true, false)).unwrap();
    let mut b = a.fork(2).unwrap();
    let mut c = a.fork(3).unwrap();
    let look = |p: &mut Member| p.on(|fs| (fs.changes(), fs.poll(r, &no_socket).unwrap() & 1));
    let woken = |p: &mut Member| {
        let some = p.take_woken();
        some.into_iter().filter(|&n| n != 0).collect::<Vec<_>>()
    };
    let (seen, 0) = look(&mut b) else { panic!() };
    a.on(|fs| fs.write_pipe(w, b"x")).unwrap();
    assert!(!b.wait(seen), "it looks again");
    assert_eq!(read_pipe(&mut b, r).unwrap(), b"x");
    let seen = look(&mut b).0;
    assert!(b.wait(seen) && b.wait(seen) && c.wait(seen));
    assert_eq!(woken(&mut a), [0; 0]);
    a.on(|fs| fs.stat(None, b"/")).unwrap();
    assert_eq!(woken(&mut a), [0; 0], "nothing changed");
    a.on(|fs| fs.write_pipe(w, b"y")).unwrap();
    assert_eq!(woken(&mut a), [2, 3], "each once");
    a.on(|fs| fs.write_pipe(w, b"z")).unwrap();
    assert_eq!(woken(&mut a), [0; 0], "they do not wait");
    let seen = look(&mut b).0;
    assert!(b.wait(seen));
    assert!(ends(b).is_none());
    a.on(|fs| fs.write_pipe(w, b"z")).unwrap();
    assert_eq!(woken(&mut a), [0; 0], "one that ended waits no more");
    let seen = look(&mut c).0;
    assert!(c.wait(seen));
    assert!(ends(a).is_none(), "its end closes the pipe");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// One process is refused a file only for want of a number, whatever it
    /// has open and wherever the host puts its limit, also below that; and
    /// it never has more files open than descriptors.
    #[test]
    fn one_process_never_meets_the_crews_bound(
        ops in prop::collection::vec((0..7usize, 0..12 as Fd, 0..12usize), 1..60),
        in_a_crew in any::<bool>(),
    ) {
        let mut a = lead(Fs::new());
        if in_a_crew {
            let b = fork(&mut a);
            ends(b);
        }
        let mut limit = FD_MAX;
        for (op, fd, n) in ops {
            let used: Vec<bool> = a.on(|fs| {
                (0..FD_MAX as Fd).map(|fd| fs.description(fd).is_ok()).collect()
            });
            let free = used[..limit].iter().filter(|&&used| !used).count();
            let (got, takes) = match op {
                0 => (a.on(|fs| fs.open(None, b"/f", CREATE, 2)).map(|_| ()), 1),
                1 => (a.on(|fs| fs.pipe(false, false)).map(|_| ()), 2),
                2 => (a.on(|fs| fs.handle_fd(b"h", false)).map(|_| ()), 1),
                3 => (a.on(|fs| fs.open(None, b"/", RDONLY, 0)).map(|_| ()), 1),
                4 if used[fd as usize] => (a.on(|fs| fs.dup(fd, 0, false, false)).map(|_| ()), 1),
                5 => {
                    limit = n + 4;
                    a.on(|fs| fs.set_limits(limit, 16));
                    (Ok(()), 0)
                }
                _ => {
                    let _ = a.on(|fs| fs.close(fd));
                    (Ok(()), 0)
                }
            };
            let want = if takes <= free { Ok(()) } else { Err(Error::TooManyFiles) };
            prop_assert_eq!(got, want);
            let (open, named) = a.on(|fs| {
                let open = fs.descs.iter().flatten().filter(|d| d.flags & PLACE == 0);
                (open.count(), fs.own.fds.iter().flatten().count())
            });
            prop_assert!(open <= named, "{} open, {} numbers", open, named);
        }
    }
}

/// Two processes ask to change the same directory, whose names a copy of the
/// cell has not counted yet and another cell holds: the names are counted
/// once, and so is the copy.
#[test]
fn what_two_ask_to_copy_is_counted_once() {
    let mut fs = Fs::new();
    for name in [&b"/a"[..], b"/b", b"/c"] {
        fs.open(None, name, CREATE, 1).unwrap();
        fs.close(0).unwrap();
    }
    let _other = fs.clone();
    fs.own();
    let names = fs.uncounted();
    let mut a = lead(fs);
    let mut b = fork(&mut a);
    let make = |p: &mut Member, name: &[u8]| p.on(|fs| fs.mkdir(None, name));
    let asks = [&mut a, &mut b].map(|p| {
        assert_eq!(make(p, b"/new"), Err(Error::NoMemory));
        p.look(|fs| fs.copies())
    });
    assert_eq!(asks.map(|c| c.names), [names; 2]);
    let asked = asks[1].bytes;
    assert!(asked > 0);

    // Each with the room it asked for, `b` first.
    let done = |p: &mut Member, name: &[u8]| {
        let twice = p.on(|fs| fs.grant());
        p.lend(asked);
        make(p, name).unwrap();
        p.on(|fs| fs.end_grant());
        (twice, p.end_lend())
    };
    assert_eq!(done(&mut b, b"/of-b"), (0, 0));
    assert_eq!(done(&mut a, b"/of-a"), (names, asked));
}

/// A block copied by one process is no copy of another's.
#[test]
fn each_counts_the_blocks_it_copies() {
    let mut fs = Fs::new();
    let fd = fs.open(None, b"/f", CREATE, 1).unwrap();
    fs.write(fd, &[1; 100], None).unwrap();
    let _other = fs.clone();
    fs.own();
    fs.unasked(|fs| fs.set_offset(fd, 0)).unwrap();
    let mut a = lead(fs);
    let mut b = fork(&mut a);
    let before = [&mut a, &mut b].map(|p| p.copied());
    b.on(|fs| fs.unasked(|fs| fs.write(fd, b"x", None)))
        .unwrap();
    let after = [&mut a, &mut b].map(|p| p.copied());
    assert_eq!(after, [before[0], before[1] + 1]);
}

/// The crew of a copy counts a block its source counts once a process writes
/// it or cuts it short, whether with a block set aside for it or not, and
/// what it lets go of is nothing it counted.
#[test]
fn a_crew_counts_the_blocks_it_takes_over() {
    let mut source = Fs::new();
    let fd = source.open(None, b"/f", CREATE, 1).unwrap();
    for _ in 0..4 {
        source.write(fd, &[1; BLOCK], None).unwrap();
    }
    let mut fs = source.clone();
    fs.own();
    let mut a = lead(fs);
    let mut b = fork(&mut a);
    let write = |fs: &mut Tables, at: usize| {
        fs.set_offset(fd, (at * BLOCK) as u64)?;
        fs.write(fd, b"x", None)
    };
    let short = 3 * BLOCK as u64 - 1;
    // A process's say only what changed.
    let sums = |p: &mut Member| (p.sums().charged, p.sums().kept, p.copied());
    let before = [&mut a, &mut b].map(sums);
    a.spare(1);
    a.on(|fs| fs.unasked(|fs| write(fs, 0))).unwrap();
    b.on(|fs| fs.unasked(|fs| write(fs, 1))).unwrap();
    b.spare(1);
    b.on(|fs| fs.unasked(|fs| fs.truncate(fd, short))).unwrap();
    a.on(|fs| fs.unasked(|fs| write(fs, 0))).unwrap(); // its own by now

    let [mut of_a, mut of_b] = before;
    (of_a.0, of_b.0) = (of_a.0 + BLOCK_COST, of_b.0 + 2 * BLOCK_COST);
    assert_eq!([&mut a, &mut b].map(sums), [of_a, of_b]);
    assert_eq!(a.on(|fs| fs.blocks()), 3);
    let old = tests::read_all(&mut source, b"/f");
    assert_eq!(old, Ok(vec![1; 4 * BLOCK]), "the source's is as it was");
}

/// A volume shared from the crew's own files bears its account. What the
/// crew changes there counts for it as for a cell of one process.
#[test]
fn a_crew_counts_a_volume_as_a_cell_does() {
    let start = || {
        let mut fs = Fs::new();
        fs.mkdir(None, b"/d").unwrap();
        let fd = fs.open(None, b"/d/f", CREATE, 1).unwrap();
        fs.write(fd, &[1; 3 * BLOCK], None).unwrap();
        let source = fs.clone(); // holds the blocks too
        fs.own();
        (fs, source, fd)
    };
    fn change(p: &mut impl Files, fd: Fd) -> Vec<[u64; 3]> {
        let volume = p.on(|fs| fs.unasked(|fs| fs.share(b"/d", view_tests::lock)));
        let _volume = volume.unwrap();
        let mut all = Vec::new();
        for step in 0..4 {
            let (was, copied) = (p.sums(), p.copied());
            p.spare(1);
            p.on(|fs| {
                fs.unasked(|fs| match step {
                    0 => fs.write(fd, b"x", Some(0)).map(|_| ()),
                    1 => fs.truncate(fd, BLOCK as u64),
                    2 => fs.unlink(None, b"/d/f", false),
                    _ => fs.close(fd),
                })
            })
            .unwrap();
            let is = p.sums();
            all.push([
                is.charged.wrapping_sub(was.charged),
                is.kept.wrapping_sub(was.kept),
                p.copied().wrapping_sub(copied),
            ]);
        }
        all
    }
    let (mut alone, _held, fd) = start();
    let as_a_cell = change(&mut alone, fd);
    let (fs, mut source, fd) = start();
    assert_eq!(change(&mut lead(fs), fd), as_a_cell);
    let old = tests::read_all(&mut source, b"/d/f");
    assert_eq!(old, Ok(vec![1; 3 * BLOCK]), "the copy has them");
}

/// A block set aside that a write filled in part, and gave up, is not what the
/// next one of the same hold gets.
#[test]
fn a_block_filled_in_part_is_not_used_again() {
    let mut a = lead(Fs::new());
    let fd = a.on(|fs| fs.open(None, b"/f", CREATE, 2)).unwrap();
    a.spare(1);
    let wrote = a.on(|fs| {
        let half = fs.write_with(fd, 0, BLOCK, |to| {
            to[..100].fill(7);
            false
        });
        assert_eq!(half, Ok(None));
        fs.write_with(fd, BLOCK as u64 - 1, 1, |to| {
            to.fill(1);
            true
        })
    });
    assert_eq!(wrote, Ok(Some(1)));
    let mut all = vec![9; BLOCK];
    a.on(|fs| fs.read(fd, &mut all, Some(0))).unwrap();
    assert!(
        all[..BLOCK - 1].iter().all(|&b| b == 0),
        "bytes nobody wrote"
    );
}
