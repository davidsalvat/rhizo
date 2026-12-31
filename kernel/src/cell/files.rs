//! Cells' file systems: the empty one every cell without files
//! shares, and those `xtask` packs for the runtimes (CPython, dynamically
//! linked programs, packages, Node.js), decoded once and shared.

use super::*;
use rhizo_fs::{Files, HeldFile, Spot, Sums};

/// The files of a live cell: its own, or those of the crew it is a process of
/// (design D5 of `add-cell-processes`). Its system calls know which from
/// their beginning; as [`Files`], for what is not worth it, each access looks.
#[derive(Debug)]
pub(super) enum CellFiles {
    One(Fs),
    Crew(Box<CrewFiles>),
}

/// A process's hold on the files of its crew.
pub(super) type CrewFiles = rhizo_fs::Process<CrewLock>;

/// The lock they are behind: after the sockets', before the frames'.
#[derive(Debug)]
pub(super) struct CrewLock(Global<rhizo_fs::Crew>);

/// In-kernel tests: whether each CPU holds the lock of a crew's files.
#[cfg(feature = "ktest")]
static HOLDS_FILES: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];

/// In-kernel tests: this CPU is to take `lock`, which with a crew's files held
/// must be neither the scheduler's nor the sockets' (design D5 of
/// `add-cell-processes`): those are held as input is put in the files.
#[cfg(feature = "ktest")]
pub fn takes_lock(lock: u64) {
    if HOLDS_FILES[crate::arch::cpu::index()].load(Ordering::Relaxed) {
        let before = [
            sched::RUNNING.load(Ordering::Acquire),
            &raw const NET as u64,
        ];
        assert!(!before.contains(&lock), "taken with a crew's files held");
    }
}

impl rhizo_fs::CrewLock for CrewLock {
    fn with<R>(&self, f: impl FnOnce(&mut rhizo_fs::Crew) -> R) -> R {
        #[cfg(feature = "ktest")]
        return self.0.with(|crew| {
            let here = &HOLDS_FILES[crate::arch::cpu::index()];
            here.store(true, Ordering::Relaxed);
            let r = f(crew);
            here.store(false, Ordering::Relaxed);
            r
        });
        #[cfg(not(feature = "ktest"))]
        self.0.with(f)
    }

    fn into_inner(self) -> rhizo_fs::Crew {
        self.0.into_inner()
    }
}

/// `$body` with the files `$fs` as what they are.
macro_rules! whichever {
    ($files:expr, $fs:ident => $body:expr) => {
        match $files {
            CellFiles::One($fs) => $body,
            CellFiles::Crew($fs) => $body,
        }
    };
}

impl CellFiles {
    /// The files of a cell that is no process of a crew, as one that has not
    /// run yet, or is about to be captured, is not.
    pub(super) fn sole(&self) -> &Fs {
        match self {
            Self::One(fs) => fs,
            Self::Crew(_) => unreachable!("a crew's files"),
        }
    }

    /// [`sole`](Self::sole), to change them.
    pub(super) fn sole_mut(&mut self) -> &mut Fs {
        self.one().expect("a crew's files")
    }

    /// [`sole`](Self::sole), as the cell ends.
    #[inline(always)]
    pub(super) fn into_sole(mut self) -> Fs {
        let _ = self.one();
        match self {
            Self::One(fs) => fs,
            Self::Crew(_) => unreachable!("a crew's files"),
        }
    }

    /// The files as a cell's of one process, which they are again once it is
    /// alone in its crew; `None` if it is not.
    #[inline(always)]
    pub(super) fn one(&mut self) -> Option<&mut Fs> {
        if let Self::Crew(_) = self {
            self.end_crew();
        }
        match self {
            Self::One(fs) => Some(fs),
            Self::Crew(_) => None,
        }
    }

    #[cold]
    #[inline(never)]
    fn end_crew(&mut self) {
        if let Self::Crew(process) = core::mem::replace(self, Self::One(no_files())) {
            *self = match process.alone() {
                Ok(fs) => Self::One(fs),
                Err(process) => Self::Crew(process),
            };
        }
    }

    /// Makes them those of a crew, of which the cell is the first process.
    /// `false` if it is one already, or shares its tables.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "no cell makes processes yet")
    )]
    pub(super) fn start_crew(&mut self) -> bool {
        let own = matches!(self, Self::One(fs) if !fs.is_shared());
        if own && let Self::One(fs) = core::mem::replace(self, Self::One(no_files())) {
            let lock = |crew| CrewLock(Global::new(crew));
            *self = Self::Crew(Box::new(CrewFiles::first(fs, lock)));
        }
        own
    }

    /// Bytes the files take that count against the cell's memory quota
    /// ([`rhizo_abi::files_hold`]). Of this, and of the two below, a crew's
    /// say only what changed between two readings.
    pub(super) fn hold(&mut self) -> u64 {
        match self {
            Self::One(fs) => rhizo_abi::files_hold(fs),
            Self::Crew(process) => rhizo_abi::sums_hold(process.sums()),
        }
    }

    /// Bytes of names, [`Tables::names`].
    pub(super) fn names(&mut self) -> u64 {
        match self {
            Self::One(fs) => fs.names(),
            Self::Crew(process) => process.sums().names,
        }
    }

    /// Bytes of file data, [`Tables::kept`].
    pub(super) fn kept(&mut self) -> u64 {
        match self {
            Self::One(fs) => fs.kept(),
            Self::Crew(process) => process.sums().kept,
        }
    }

    /// [`Fs::set_limits`].
    pub(super) fn set_limits(&mut self, files: usize, sockets: usize) {
        match self {
            Self::One(fs) => fs.set_limits(files, sockets),
            Self::Crew(process) => process.on(|t| t.set_limits(files, sockets)),
        }
    }
}

#[cfg(feature = "ktest")]
impl Host {
    /// Makes the files of live cell `id` a crew's, of which it is the only
    /// process.
    pub fn start_crew_files(&mut self, id: u32) -> bool {
        let start = |l: &mut Live| {
            l.fs.sole_mut().own();
            l.fs.start_crew()
        };
        self.with_live(id, start) == Some(true)
    }
}

impl Files for CellFiles {
    const CREW: bool = true;

    fn look<R>(&mut self, piece: impl FnOnce(&Tables) -> R) -> R {
        whichever!(self, fs => fs.look(piece))
    }
    fn on<R>(&mut self, piece: impl FnOnce(&mut Tables) -> R) -> R {
        whichever!(self, fs => fs.on(piece))
    }
    fn whole<R>(&mut self, piece: impl FnOnce(&mut Fs) -> R) -> R {
        whichever!(self, fs => fs.whole(piece))
    }
    fn turn<R>(
        &mut self,
        tid: u32,
        of: impl FnOnce(&Tables) -> Spot,
        piece: impl FnOnce(&mut Tables) -> (R, bool),
    ) -> rhizo_fs::Result<R> {
        whichever!(self, fs => fs.turn(tid, of, piece))
    }
    fn begins(&mut self) {
        whichever!(self, fs => fs.begins())
    }
    fn waits(&mut self) {
        whichever!(self, fs => fs.waits())
    }
    fn in_turn(&self) -> bool {
        whichever!(self, fs => fs.in_turn())
    }
    fn end_turns(&mut self, goes_on: impl Fn(u32) -> bool) -> bool {
        whichever!(self, fs => fs.end_turns(goes_on))
    }
    fn spare(&mut self, blocks: usize) {
        whichever!(self, fs => fs.spare(blocks))
    }
    fn alone(&mut self) -> Option<&mut Fs> {
        match self {
            Self::One(fs) => Some(fs),
            Self::Crew(_) => None,
        }
    }
    fn is_shared(&self) -> bool {
        whichever!(self, fs => fs.is_shared())
    }
    fn sums(&mut self) -> Sums {
        whichever!(self, fs => fs.sums())
    }
    fn copied(&mut self) -> u64 {
        whichever!(self, fs => fs.copied())
    }
    fn sockets_left(&mut self) -> usize {
        whichever!(self, fs => fs.sockets_left())
    }
    fn exec(&mut self, file: &HeldFile) -> rhizo_fs::Result<()> {
        whichever!(self, fs => fs.exec(file))
    }
    fn lend(&mut self, paid: u64) {
        whichever!(self, fs => fs.lend(paid))
    }
    fn end_lend(&mut self) -> u64 {
        whichever!(self, fs => fs.end_lend())
    }
    fn may_have_back(&mut self, short: bool) -> bool {
        whichever!(self, fs => fs.may_have_back(short))
    }
    fn lent_back(&mut self) -> u64 {
        whichever!(self, fs => fs.lent_back())
    }
}

/// The file system of a cell given no files, and its encoding: built once,
/// then shared copy-on-write by every such cell, so spawning or resuming one
/// builds no table.
static NO_FILES: Global<Option<rhizo_fs::Base>> = Global::new(None);

fn with_no_files<R>(f: impl FnOnce(&rhizo_fs::Base) -> R) -> R {
    NO_FILES.with(|slot| {
        f(slot.get_or_insert_with(|| {
            let mut fs = Fs::new();
            rhizo_files(&mut fs);
            rhizo_fs::Base::new(fs)
        }))
    })
}

/// An empty file system for a new cell (shared until the cell writes).
pub fn no_files() -> Fs {
    with_no_files(rhizo_fs::Base::files)
}

/// The file system a snapshot holds, or `whole` if it is there
/// ([`Host::beside`]), shared with [`NO_FILES`] when it has
/// no files, and the bytes of its tables if they are its own: they count for
/// the cell, which counts shared ones at its first change
/// (`bound-file-copies`).
#[inline(always)]
pub(super) fn files_of(snapshot: &Snapshot, whole: &Option<Snapshot>) -> (Fs, u64) {
    match snapshot.plain_files() {
        true => (no_files(), 0),
        false => decoded_files(whole.as_ref().unwrap_or(snapshot)),
    }
}

/// The files of a snapshot that has some, sharing with [`NO_FILES`] what it
/// kept of it (its `/run/rhizo` among them).
#[inline(never)]
fn decoded_files(snapshot: &Snapshot) -> (Fs, u64) {
    let mine = snapshot.files_bytes();
    let mut fs = with_no_files(|base| match mine == base.bytes() {
        true => Some(base.files()),
        false => Fs::decode_trusted_sharing(mine, base).ok(),
    })
    .unwrap_or_else(|| snapshot.files());
    if let Some(program) = snapshot.program() {
        fs.restore_program(program);
    }
    let tables = fs.count_tables();
    (fs, tables)
}

/// The files a CPython cell starts with (`cpython-files`, packed by `xtask`:
/// the standard library under `/usr/lib/python3.13` and `/app/agent_demo.py`;
/// design D2 of `add-cpython`), decoded once and published, then shared
/// copy-on-write by every CPython cell; `None` when CPython was not built.
#[cfg_attr(
    not(any(feature = "ktest", feature = "bench-cell")),
    allow(dead_code, reason = "used by in-kernel tests and benchmarks")
)]
pub fn cpython_files() -> Option<Fs> {
    static FILES: Global<Option<Fs>> = Global::new(None);
    let bytes = test_image("cpython-files");
    if bytes.is_empty() {
        return None;
    }
    Some(FILES.with(|files| files.get_or_insert_with(|| published(bytes)).clone()))
}

/// The host's file set `bytes`, decoded and published (design D21 of
/// `add-cell-hierarchy`): public, the pages of its executables and
/// libraries loaded now and kept as long as the kernel runs, shared by
/// every domain.
#[cfg_attr(
    not(any(feature = "ktest", feature = "bench-cell")),
    allow(dead_code, reason = "used by in-kernel tests and benchmarks")
)]
pub(super) fn published(bytes: &[u8]) -> Fs {
    let mut fs = Fs::decode(bytes).expect("xtask packs a valid file system");
    rhizo_files(&mut fs);
    publish_files(&mut fs);
    fs
}

/// The files of the dynamically linked `hello` (`dynamic-files`, packed by
/// `xtask` with its interpreter and libraries; change
/// `add-dynamic-linking`), decoded once and published, then shared
/// copy-on-write by every cell given them; `None` when they were not
/// packed.
#[cfg_attr(
    not(any(feature = "ktest", feature = "control")),
    allow(dead_code, reason = "used by in-kernel tests and the control kernel")
)]
pub fn dynamic_files() -> Option<Fs> {
    static FILES: Global<Option<Fs>> = Global::new(None);
    decoded(&FILES, "dynamic-files")
}

/// The files of the distribution's programs (`distro-files`: `ls`, `sort`,
/// `python3`, their interpreter, libraries and data), decoded for each
/// caller; packed natively only, and embedded in test kernels only. A test
/// fixture, not a set the host ships: not published (design D21 of
/// `add-cell-hierarchy`), so each cell copies the pages it maps, and
/// not kept decoded either: that pins about 16 MiB.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn distro_files() -> Option<Fs> {
    let bytes = test_image("distro-files");
    (!bytes.is_empty()).then(|| {
        let mut fs = Fs::decode(bytes).expect("xtask packs a valid file system");
        rhizo_files(&mut fs);
        fs
    })
}

/// The files of the dynamically linked CPython with packages from PyPI
/// (`packages-files`: numpy, requests and what they need, change
/// `add-pip-packages`), as [`dynamic_files`]; packed natively only, with
/// CPython, and embedded in the `packages` kernels only.
#[cfg_attr(
    not(any(feature = "packages", feature = "bench-cell")),
    allow(dead_code, reason = "used by the package tests and benchmark")
)]
pub fn packages_files() -> Option<Fs> {
    static FILES: Global<Option<Fs>> = Global::new(None);
    decoded(&FILES, "packages-files")
}

/// The files of Node.js (`node-files`: the official build, its interpreter
/// and libraries, `/app/demo.js`; change `add-node-workload`), as
/// [`dynamic_files`]; embedded in the `node` kernels only.
#[cfg_attr(
    not(any(feature = "node", feature = "bench-cell")),
    allow(dead_code, reason = "used by the Node.js tests and benchmark")
)]
pub fn node_files() -> Option<Fs> {
    static FILES: Global<Option<Fs>> = Global::new(None);
    decoded(&FILES, "node-files")
}

/// The files of the demo compiled by Bun (`bun-files`: the program, its
/// interpreter and libraries; change `add-bun-workload`), as
/// [`dynamic_files`]; embedded in the `bun` kernels only.
#[cfg_attr(
    not(any(feature = "bun", feature = "bench-cell")),
    allow(dead_code, reason = "used by the Bun tests and benchmark")
)]
pub fn bun_files() -> Option<Fs> {
    static FILES: Global<Option<Fs>> = Global::new(None);
    decoded(&FILES, "bun-files")
}

/// The files of Bun itself (`bun-jit-files`: the official build, which runs
/// `/app/demo.js` and `/app/serve.js` with its JIT), as [`bun_files`], in
/// the test kernel only.
#[cfg_attr(
    not(all(feature = "bun", feature = "ktest")),
    allow(dead_code, reason = "used by the Bun tests")
)]
pub fn bun_jit_files() -> Option<Fs> {
    static FILES: Global<Option<Fs>> = Global::new(None);
    decoded(&FILES, "bun-jit-files")
}

/// The file system packed as test image `name`, decoded into `slot` the
/// first time; `None` when it was not packed.
#[cfg_attr(
    not(any(feature = "ktest", feature = "bench-cell")),
    allow(dead_code, reason = "used by in-kernel tests and benchmarks")
)]
fn decoded(slot: &Global<Option<Fs>>, name: &str) -> Option<Fs> {
    let bytes = test_image(name);
    if bytes.is_empty() {
        return None;
    }
    Some(slot.with(|files| files.get_or_insert_with(|| published(bytes)).clone()))
}
