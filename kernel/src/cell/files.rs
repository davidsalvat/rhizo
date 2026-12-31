//! Cells' file systems: the empty one every cell without files
//! shares, and those `xtask` packs for the runtimes (CPython, dynamically
//! linked programs, packages, Node.js), decoded once and shared.

use super::*;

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
