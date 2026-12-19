//! Views from inside (spec `files`, tasks 3.3 and 3.4 of
//! `add-cell-hierarchy`, design D11): a cell the host gives views, or one
//! changing its own names, in one of these modes:
//!
//! - `climb`: with a live view at `/v` (a directory `sub` in it) and a
//!   snapshot view at `/s`, and a file `/secret` of its own: opens
//!   `../../secret` from the root of each view and `../../../secret` from
//!   `/v/sub`, each of which must find nothing (`..` stays at a view's
//!   root), then renames a file of each view into its own tree and one of
//!   its own into each, which must fail with `EXDEV`; prints `climb ok`;
//! - `read-only`: with a read-only live view at `/r` and a snapshot view
//!   at `/s`, each holding a file `a`: tries to open `a` for writing,
//!   create, make a directory, remove and rename in each, which must fail
//!   with `EROFS`, and to write through `a` opened for reading (`EBADF`);
//!   prints `read-only ok`;
//! - `churn N`: makes `/w/x`, then N times creates `/w/y`, renames it to
//!   `/w/z`, removes it, makes and removes `/w/d`, renames `/w/x` to
//!   `/w/x2` and back, yielding each time; prints `churned`;
//! - `watch N`: makes `/w/x`, then N times lists `/w` and looks up `/w/x`,
//!   `/w/y` and `/w/z`, yielding each time: the listing must stay the
//!   first one, `x` present and the others missing (another cell's names
//!   never show); prints `listings unchanged`;
//! - `read`: sleeps until the host wakes it, then reads `/v/data` to its
//!   end in 64 KiB reads, which must come to 1 MiB, and exits
//!   (`cell.view_read_us` and `cell.own_read_us`: `/v` a live view, or its
//!   own directory).
//!
//! Any other outcome prints what failed and exits with 1.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, number, print, sleep_ns, syscall, yield_now};

#[cfg(target_arch = "aarch64")]
mod more {
    pub const MKDIRAT: usize = 34;
    pub const UNLINKAT: usize = 35;
    pub const RENAMEAT: usize = 38;
    pub const CHDIR: usize = 49;
    pub const GETDENTS64: usize = 61;
    pub const NEWFSTATAT: usize = 79;
}
#[cfg(target_arch = "x86_64")]
mod more {
    pub const MKDIRAT: usize = 258;
    pub const UNLINKAT: usize = 263;
    pub const RENAMEAT: usize = 264;
    pub const CHDIR: usize = 80;
    pub const GETDENTS64: usize = 217;
    pub const NEWFSTATAT: usize = 262;
}
use more::*;

const AT_FDCWD: usize = -100isize as usize;
const AT_REMOVEDIR: usize = 0x200;
const O_WRONLY: usize = 1;
const O_CREAT: usize = 0o100;
const O_DIRECTORY: usize = 0o200000;
const ENOENT: isize = 2;
const EBADF: isize = 9;
const EXDEV: isize = 18;
const EROFS: isize = 30;

/// `path` (NUL-terminated) as an argument.
fn p(path: &[u8]) -> usize {
    path.as_ptr() as usize
}

fn open_at(dir: usize, path: &[u8], flags: usize) -> isize {
    syscall(nr::OPENAT, [dir, p(path), flags, 0o644, 0, 0])
}

fn close(fd: isize) {
    syscall(nr::CLOSE, [fd as usize, 0, 0, 0, 0, 0]);
}

fn rename(from: &[u8], to: &[u8]) -> isize {
    syscall(RENAMEAT, [AT_FDCWD, p(from), AT_FDCWD, p(to), 0, 0])
}

fn mkdir(path: &[u8]) -> isize {
    syscall(MKDIRAT, [AT_FDCWD, p(path), 0o755, 0, 0, 0])
}

fn unlink(path: &[u8], flags: usize) -> isize {
    syscall(UNLINKAT, [AT_FDCWD, p(path), flags, 0, 0, 0])
}

fn chdir(path: &[u8]) -> isize {
    syscall(CHDIR, [p(path), 0, 0, 0, 0, 0])
}

/// Whether `path` exists (`newfstatat`).
fn exists(path: &[u8]) -> bool {
    let mut stat = [0u8; 256];
    syscall(
        NEWFSTATAT,
        [AT_FDCWD, p(path), stat.as_mut_ptr() as usize, 0, 0, 0],
    ) == 0
}

/// The listing of directory `path` (`getdents64`) into `buf`: its length.
fn list(path: &[u8], buf: &mut [u8]) -> usize {
    let fd = open_at(AT_FDCWD, path, O_DIRECTORY);
    check(fd >= 0, "open the directory");
    let n = syscall(
        GETDENTS64,
        [fd as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0],
    );
    check(n > 0, "getdents64");
    close(fd);
    n as usize
}

/// Makes `/w/x`.
fn make_w() {
    check(mkdir(b"/w\0") == 0, "mkdir /w");
    let fd = open_at(AT_FDCWD, b"/w/x\0", O_WRONLY | O_CREAT);
    check(fd >= 0, "create /w/x");
    close(fd);
}

fn climb() {
    for (root, sub) in [(&b"/v\0"[..], &b"/v/sub\0"[..]), (b"/s\0", b"/s/sub\0")] {
        check(chdir(root) == 0, "chdir into the view");
        check(
            open_at(AT_FDCWD, b"../../secret\0", 0) == -ENOENT,
            "../../secret from the view's root",
        );
        let a = open_at(AT_FDCWD, b"../a\0", 0);
        check(a >= 0, "../a from the view's root is its own a");
        close(a);
        let dir = open_at(AT_FDCWD, sub, O_DIRECTORY);
        check(dir >= 0, "open sub");
        check(
            open_at(dir as usize, b"../../../secret\0", 0) == -ENOENT,
            "../../../secret from sub",
        );
        close(dir);
    }
    check(chdir(b"/\0") == 0, "chdir /");
    check(
        rename(b"/v/a\0", b"/stolen\0") == -EXDEV,
        "rename out of the live view",
    );
    check(
        rename(b"/secret\0", b"/v/planted\0") == -EXDEV,
        "rename into the live view",
    );
    check(
        rename(b"/s/a\0", b"/stolen\0") == -EXDEV,
        "rename out of the snapshot view",
    );
    check(
        rename(b"/secret\0", b"/s/planted\0") == -EXDEV,
        "rename into the snapshot view",
    );
    check(
        exists(b"/secret\0") && !exists(b"/stolen\0"),
        "own files unchanged",
    );
    print(b"climb ok\n");
}

fn read_only() {
    for (a, new, dir, b) in [
        (
            &b"/r/a\0"[..],
            &b"/r/new\0"[..],
            &b"/r/d\0"[..],
            &b"/r/b\0"[..],
        ),
        (b"/s/a\0", b"/s/new\0", b"/s/d\0", b"/s/b\0"),
    ] {
        check(open_at(AT_FDCWD, a, O_WRONLY) == -EROFS, "open for writing");
        check(
            open_at(AT_FDCWD, new, O_WRONLY | O_CREAT) == -EROFS,
            "create",
        );
        check(mkdir(dir) == -EROFS, "mkdir");
        check(unlink(a, 0) == -EROFS, "unlink");
        check(rename(a, b) == -EROFS, "rename within");
        let fd = open_at(AT_FDCWD, a, 0);
        check(fd >= 0, "open for reading");
        let n = syscall(nr::WRITE, [fd as usize, p(b"x"), 1, 0, 0, 0]);
        check(n == -EBADF, "write through a descriptor for reading");
        close(fd);
        check(
            exists(a) && !exists(new) && !exists(b),
            "the view unchanged",
        );
    }
    print(b"read-only ok\n");
}

fn churn(n: usize) {
    make_w();
    for _ in 0..n {
        let fd = open_at(AT_FDCWD, b"/w/y\0", O_WRONLY | O_CREAT);
        check(fd >= 0, "create /w/y");
        close(fd);
        check(rename(b"/w/y\0", b"/w/z\0") == 0, "rename y z");
        check(unlink(b"/w/z\0", 0) == 0, "unlink z");
        check(mkdir(b"/w/d\0") == 0, "mkdir d");
        check(unlink(b"/w/d\0", AT_REMOVEDIR) == 0, "rmdir d");
        check(rename(b"/w/x\0", b"/w/x2\0") == 0, "rename x x2");
        check(rename(b"/w/x2\0", b"/w/x\0") == 0, "rename x2 x");
        yield_now();
    }
    print(b"churned\n");
}

fn watch(n: usize) {
    make_w();
    let (mut first, mut now) = ([0u8; 512], [0u8; 512]);
    let len = list(b"/w\0", &mut first);
    for _ in 0..n {
        let again = list(b"/w\0", &mut now);
        check(
            again == len && now[..len] == first[..len],
            "the listing stays",
        );
        check(exists(b"/w/x\0"), "x is there");
        check(!exists(b"/w/y\0") && !exists(b"/w/z\0"), "y and z are not");
        yield_now();
    }
    print(b"listings unchanged\n");
}

const CHUNK: usize = 64 << 10;

static mut BUF: [u8; CHUNK] = [0; CHUNK];

fn read() {
    sleep_ns(3_600_000_000_000);
    // SAFETY: single-threaded program; the only reference to BUF.
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };
    let fd = open_at(AT_FDCWD, b"/v/data\0", 0);
    check(fd >= 0, "open /v/data");
    let mut total = 0;
    loop {
        let n = syscall(
            nr::READ,
            [fd as usize, buf.as_mut_ptr() as usize, CHUNK, 0, 0, 0],
        );
        check(n >= 0, "read");
        if n == 0 {
            break;
        }
        total += n as usize;
    }
    check(total == 1 << 20, "1 MiB read");
    close(fd);
}

fn main() -> i32 {
    let n = || arg(2).map_or(100, number);
    match arg(1) {
        Some(b"climb") => climb(),
        Some(b"read-only") => read_only(),
        Some(b"churn") => churn(n()),
        Some(b"watch") => watch(n()),
        Some(b"read") => read(),
        _ => check(false, "mode"),
    }
    0
}

rhizo_cells::entry!(main);
