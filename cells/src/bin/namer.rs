//! Hostile: makes directories with the longest names until the kernel
//! refuses (`ENOSPC`: its limit on files, or memory), then prints
//! `names full` and exits. With the argument `change` it waits instead, and
//! each copy of it, once the host wakes it, removes one of them, says
//! whether the kernel had memory for that, and sleeps. `room` does the
//! same with 16 names given back first. With `sockets` it gives back 8,
//! binds a socket to a name and removes that name 100 times, and says how
//! many directories it may make then. With `make`, it
//! prints `ready`, and once the host wakes it makes one directory and one
//! file, and prints `made`. With `each` it makes 1500 directories, prints
//! `ready`, makes one in each of them once woken twice, prints `changed`,
//! and once woken again asks for more memory than there is and prints
//! `full`. With `deep` it makes each directory in the one before, prints
//! `names full`, and once woken asks for its working directory. Never run on
//! Linux.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, print, sleep_ns, syscall};

#[cfg(target_arch = "aarch64")]
const MKDIRAT: usize = 34;
#[cfg(target_arch = "aarch64")]
const UNLINKAT: usize = 35;
#[cfg(target_arch = "x86_64")]
const MKDIRAT: usize = 258;
#[cfg(target_arch = "x86_64")]
const UNLINKAT: usize = 263;

#[cfg(target_arch = "aarch64")]
const GETCWD: usize = 17;
#[cfg(target_arch = "aarch64")]
const CHDIR: usize = 49;
#[cfg(target_arch = "x86_64")]
const GETCWD: usize = 79;
#[cfg(target_arch = "x86_64")]
const CHDIR: usize = 80;

const ENAMETOOLONG: isize = -36;
const ENOMEM: isize = -12;
const ENOSPC: isize = -28;
const AT_REMOVEDIR: usize = 0x200;
const AT_FDCWD: usize = -100isize as usize;

/// Puts `i` in hex at the front of `name`.
fn number(name: &mut [u8; 256], i: usize) {
    for (d, b) in name[..16].iter_mut().enumerate() {
        *b = b"0123456789abcdef"[(i >> (4 * d)) & 15];
    }
}

/// Binds a new socket to `/sss…`, 100 bytes long, and closes it; the bind's
/// answer.
fn bound() -> isize {
    let mut name = [b's'; 103];
    (name[0], name[1], name[2], name[102]) = (1, 0, b'/', 0); // AF_UNIX
    let s = syscall(nr::SOCKET, [1, 1, 0, 0, 0, 0]);
    check(s >= 0, "a socket");
    let at = name.as_ptr() as usize;
    let r = syscall(nr::BIND, [s as usize, at, name.len(), 0, 0, 0]);
    if r == 0 {
        let gone = syscall(UNLINKAT, [AT_FDCWD, at + 2, 0, 0, 0, 0]);
        check(gone == 0, "removes its name");
    }
    syscall(nr::CLOSE, [s as usize, 0, 0, 0, 0, 0]);
    r
}

fn main() -> i32 {
    if arg(1) == Some(b"make") {
        print(b"ready\n");
        sleep_ns(3_600_000_000_000);
        let made = |nr, name: &core::ffi::CStr, how| {
            check(
                syscall(nr, [AT_FDCWD, name.as_ptr() as usize, how, 0o600, 0, 0]) >= 0,
                "makes a name",
            );
        };
        made(MKDIRAT, c"/dir", 0o755);
        made(nr::OPENAT, c"/file", 0o102); // O_RDWR | O_CREAT
        print(b"made\n");
        return 0;
    }
    if arg(1) == Some(b"each") {
        let make = |inner: bool| {
            let mut path = *b"/0000/x\0";
            path[5] = if inner { b'/' } else { 0 };
            for i in 0usize..1500 {
                for (d, b) in path[1..5].iter_mut().enumerate() {
                    *b = b"0123456789abcdef"[(i >> (4 * d)) & 15];
                }
                let at = path.as_ptr() as usize;
                let r = syscall(MKDIRAT, [AT_FDCWD, at, 0o755, 0, 0, 0]);
                check(r == 0, "makes each directory");
            }
        };
        make(false);
        print(b"ready\n");
        sleep_ns(3_600_000_000_000);
        // Copied meanwhile: the page of the stack it writes is its own again
        // before the host lets others take all memory.
        sleep_ns(3_600_000_000_000);
        make(true);
        print(b"changed\n");
        sleep_ns(3_600_000_000_000);
        let r = syscall(nr::MMAP, [0, 1 << 40, 3, 0x22, usize::MAX, 0]);
        check(r < 0, "more memory than there is");
        print(b"full\n");
        sleep_ns(3_600_000_000_000);
    }
    let mut name = [b'n'; 256];
    name[255] = 0;
    // Room for one socket, kept while the names take the rest.
    let sockets = arg(1) == Some(b"sockets");
    let room = if sockets {
        syscall(nr::SOCKET, [1, 1, 0, 0, 0, 0])
    } else {
        0
    };
    check(room >= 0, "a socket");
    if arg(1) == Some(b"deep") {
        let at = name.as_ptr() as usize;
        while syscall(MKDIRAT, [AT_FDCWD, at, 0o755, 0, 0, 0]) == 0 {
            check(syscall(CHDIR, [at, 0, 0, 0, 0, 0]) == 0, "goes down");
        }
        print(b"names full\n");
        sleep_ns(3_600_000_000_000);
        for _ in 0..100 {
            let r = syscall(GETCWD, [at, 256, 0, 0, 0, 0]);
            check(r == ENAMETOOLONG, "a path too long to give");
        }
        return 0;
    }
    for i in 0usize.. {
        number(&mut name, i); // a different name each time
        let r = syscall(MKDIRAT, [AT_FDCWD, name.as_ptr() as usize, 0o755, 0, 0, 0]);
        if r != 0 {
            check(r == ENOSPC, "mkdir fails with ENOSPC");
            break;
        }
    }
    let at = name.as_ptr() as usize;
    if sockets {
        const GIVEN: usize = 8;
        syscall(nr::CLOSE, [room as usize, 0, 0, 0, 0, 0]);
        check(bound() == ENOMEM, "no room for a socket's name");
        for i in 0..GIVEN {
            number(&mut name, i);
            let r = syscall(UNLINKAT, [AT_FDCWD, at, AT_REMOVEDIR, 0, 0, 0]);
            check(r == 0, "rmdir works");
        }
        for _ in 0..100 {
            check(bound() == 0, "binds a socket");
        }
        // Again its room is not for names.
        let room = syscall(nr::SOCKET, [1, 1, 0, 0, 0, 0]);
        check(room >= 0, "a socket");
        for i in 0..=GIVEN {
            number(&mut name, i);
            let r = syscall(MKDIRAT, [AT_FDCWD, at, 0o755, 0, 0, 0]);
            check(
                r == if i < GIVEN { 0 } else { ENOSPC },
                "as many as it gave back",
            );
        }
        print(b"as many names\n");
        return 0;
    }
    if arg(1) == Some(b"room") {
        for i in 16..32 {
            number(&mut name, i);
            let r = syscall(UNLINKAT, [AT_FDCWD, at, AT_REMOVEDIR, 0, 0, 0]);
            check(r == 0, "rmdir works");
        }
    }
    // Read before the host is told to copy the cell.
    let pid = || syscall(nr::GETPID, [0; 6]);
    let source = pid();
    print(b"names full\n");
    if arg(1).is_some() {
        // The cell itself waits to be copied; its copies go on, each taking
        // the pages it writes before it says it is ready, and none after.
        while pid() == source {
            sleep_ns(10_000_000);
        }
        number(&mut name, 5);
        print(b"ready\n");
        sleep_ns(3_600_000_000_000);
        let r = syscall(UNLINKAT, [AT_FDCWD, at, AT_REMOVEDIR, 0, 0, 0]);
        check(r == 0 || r == ENOMEM, "rmdir works or fails with ENOMEM");
        print(if r == 0 { b"removed\n" } else { b"refused\n" });
        sleep_ns(3_600_000_000_000);
    }
    0
}

rhizo_cells::entry!(main);
