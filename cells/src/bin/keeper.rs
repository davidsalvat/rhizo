//! Pages that are not writable, changed between two tracked saves (change
//! `smaller-diffs`, design D3). Maps four anonymous pages and fills them,
//! makes them read-only, maps a write-or-execute page and runs it, and
//! maps a page of a file read-only; prints `ready` and yields: the host
//! saves it there with tracking and resumes it. Then it changes them as
//! argument 1 says, prints `done`, yields until the host has written
//! the file `check` (at once when no host does: run alone, it never
//! waits), checks what it sees and exits:
//! - `none`: nothing;
//! - `mprotect`: page 0 made writable, written, and read-only again;
//! - `protnone`: page 1 made inaccessible, then writable, written, and
//!   read-only again;
//! - `remap`: page 2 unmapped, mapped again at its address, written, and
//!   made read-only;
//! - `kernel`: the kernel asked to write into page 3 (`read` from a pipe
//!   into it): `EFAULT`, the page unchanged;
//! - `wx`: the write-or-execute page written and run again;
//! - `file`: the file written where its page is mapped;
//! - `wipe`: page 0 marked `MADV_WIPEONFORK`, not written: zeros in every
//!   copy and after a resume, its contents where nothing copies the cell.
//!
//! Each copy writes its own identifier, so a fork's copies differ.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, print, syscall, yield_now};

#[cfg(target_arch = "aarch64")]
const MPROTECT: usize = 226;
#[cfg(target_arch = "x86_64")]
const MPROTECT: usize = 10;
/// The instruction `ret`.
#[cfg(target_arch = "aarch64")]
const RET: u32 = 0xd65f_03c0;
#[cfg(target_arch = "x86_64")]
const RET: u32 = 0xc3;

const PAGE: usize = 4096;
const READ: usize = 1;
const RW: usize = 3;
const AT_FDCWD: usize = -100isize as usize;
#[cfg(target_arch = "aarch64")]
const FACCESSAT: usize = 48;
#[cfg(target_arch = "x86_64")]
const FACCESSAT: usize = 269;
const EFAULT: isize = -14;
const MADV_WIPEONFORK: usize = 18;

fn protect(at: usize, prot: usize) {
    check(
        syscall(MPROTECT, [at, PAGE, prot, 0, 0, 0]) == 0,
        "mprotect",
    );
}

/// Word 0 of page `at`.
fn word(at: usize) -> *mut u64 {
    at as *mut u64
}

fn read(at: usize) -> u64 {
    // SAFETY: `at` is a page this cell mapped readable.
    unsafe { word(at).read_volatile() }
}

fn write(at: usize, v: u64) {
    // SAFETY: `at` is a page this cell mapped writable.
    unsafe { word(at).write_volatile(v) }
}

/// Makes code written at `at` visible to instruction fetch: on AArch64
/// the data cache is cleaned and the instruction cache invalidated to the
/// point of unification, as a JIT does (on Rhizo the page's flip to
/// running does it too; on Linux the page stays writable and
/// executable, so only this does). x86_64 keeps them coherent.
fn sync_code(at: usize) {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: cache maintenance by address on memory this cell can read
    // (`SCTLR_EL1.UCI` lets EL0 do it, on Linux and on Rhizo); it changes
    // no memory.
    unsafe {
        core::arch::asm!(
            "dc cvau, {a}",
            "dsb ish",
            "ic ivau, {a}",
            "dsb ish",
            "isb",
            a = in(reg) at,
            options(nostack)
        );
    }
    #[cfg(target_arch = "x86_64")]
    let _ = at;
}

/// Runs the write-or-execute page at `at`, a `ret`.
fn run(at: usize) {
    // SAFETY: the page holds a `ret` and is executable once faulted in.
    let f: extern "C" fn() = unsafe { core::mem::transmute(at) };
    f();
}

fn main() -> i32 {
    let mode = arg(1).unwrap_or(b"none");
    let p = syscall(nr::MMAP, [0, 4 * PAGE, RW, 0x22, usize::MAX, 0]);
    check(p > 0, "mmap");
    let page = |i: usize| p as usize + i * PAGE;
    for i in 0..4 {
        write(page(i), i as u64 + 1);
        protect(page(i), READ);
    }
    let wx = syscall(nr::MMAP, [0, PAGE, 7, 0x22, usize::MAX, 0]);
    check(wx > 0, "mmap wx");
    let wx = wx as usize;
    // SAFETY: the page was just mapped writable.
    unsafe { (wx as *mut u32).write_volatile(RET) };
    sync_code(wx);
    run(wx);
    let path = b"kept.bin\0";
    let fd = syscall(
        nr::OPENAT,
        [AT_FDCWD, path.as_ptr() as usize, 0x42, 0o600, 0, 0],
    );
    check(fd >= 0, "open");
    let bytes = [0x5au8; PAGE];
    check(
        syscall(
            nr::PWRITE64,
            [fd as usize, bytes.as_ptr() as usize, PAGE, 0, 0, 0],
        ) == PAGE as isize,
        "pwrite",
    );
    let file = syscall(nr::MMAP, [0, PAGE, READ, 0x02, fd as usize, 0]);
    check(file > 0, "mmap file");
    let file = file as usize;
    check(read(file) == 0x5a5a_5a5a_5a5a_5a5a, "file page");
    print(b"ready\n");
    yield_now();

    let me = syscall(nr::GETPID, [0; 6]) as u64;
    let mut expect = [1, 2, 3, 4];
    match mode {
        b"mprotect" => {
            protect(page(0), RW);
            write(page(0), me);
            protect(page(0), READ);
            expect[0] = me;
        }
        b"protnone" => {
            protect(page(1), 0);
            protect(page(1), RW);
            check(read(page(1)) == 0, "inaccessible pages hold nothing");
            write(page(1), me);
            protect(page(1), READ);
            expect[1] = me;
        }
        b"remap" => {
            check(
                syscall(nr::MUNMAP, [page(2), PAGE, 0, 0, 0, 0]) == 0,
                "munmap",
            );
            let again = syscall(nr::MMAP, [page(2), PAGE, RW, 0x32, usize::MAX, 0]);
            check(again == page(2) as isize, "mmap again");
            write(page(2), me);
            protect(page(2), READ);
            expect[2] = me;
        }
        b"kernel" => {
            let mut fds = [0i32; 2];
            check(
                syscall(nr::PIPE2, [fds.as_mut_ptr() as usize, 0, 0, 0, 0, 0]) == 0,
                "pipe",
            );
            let (r, w) = (fds[0] as usize, fds[1] as usize);
            check(
                syscall(
                    nr::WRITE,
                    [w, me.to_le_bytes().as_ptr() as usize, 8, 0, 0, 0],
                ) == 8,
                "write",
            );
            check(
                syscall(nr::READ, [r, page(3), 8, 0, 0, 0]) == EFAULT,
                "EFAULT",
            );
        }
        b"wx" => {
            // SAFETY: a write-or-execute page: writing it makes it writable.
            unsafe { (wx as *mut u64).add(1).write_volatile(me) };
            sync_code(wx);
            run(wx);
        }
        b"file" => {
            let w = me.to_le_bytes();
            check(
                syscall(nr::PWRITE64, [fd as usize, w.as_ptr() as usize, 8, 0, 0, 0]) == 8,
                "pwrite",
            );
        }
        b"wipe" => {
            let r = syscall(nr::MADVISE, [page(0), PAGE, MADV_WIPEONFORK, 0, 0, 0]);
            check(r == 0, "madvise");
            check(read(page(0)) == 1, "kept in the cell that marks it");
            if arg(2) == Some(b"await") {
                expect[0] = 0;
            }
        }
        _ => {}
    }
    print(b"done\n");
    yield_now();
    let check_file = b"check\0";
    while arg(2) == Some(b"await")
        && syscall(
            FACCESSAT,
            [AT_FDCWD, check_file.as_ptr() as usize, 0, 0, 0, 0],
        ) != 0
    {
        yield_now();
    }
    for (i, &v) in expect.iter().enumerate() {
        check(read(page(i)) == v, "page contents");
    }
    0
}

rhizo_cells::entry!(main);
