//! The files of a crew against a model of Linux's open files.

use super::tests::RDONLY;
use super::*;
use proptest::prelude::*;
use std::collections::BTreeMap as Map;
use std::sync::Mutex;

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
    let mut b = a.fork();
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
    let mut b = a.fork();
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
    let mut b = a.fork();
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
    let mut b = a.fork();
    a.on(|fs| fs.chdir(b"/")).unwrap();
    let f = b.on(|fs| fs.open(None, b"f", CREATE, 2)).unwrap();
    b.on(|fs| fs.write(f, b"hi", None)).unwrap();
    assert_eq!(b.on(|fs| fs.getcwd()).unwrap(), b"/v/in");
    let mut c = b.fork();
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
                    let child = me.fork();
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
                    fs.descs.iter().flatten().map(|d| d.refs).collect::<Vec<_>>()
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
        let b = a.fork();
        let last = std::thread::scope(|s| {
            let b = s.spawn(|| ends(b).is_some());
            let a = ends(a).is_some();
            (a, b.join().unwrap())
        });
        assert!(last.0 != last.1, "{last:?}");
    }
}
