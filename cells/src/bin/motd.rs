//! A command of an image that stays loaded (spec `images`): with an
//! argument, writes it backwards over `/etc/motd`; without, prints what that
//! file holds. Then prints `ready` and sleeps until it is ended.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, print, sleep_ns, syscall};

const AT_FDCWD: usize = -100isize as usize;
const O_RDWR: usize = 2;

fn main() -> i32 {
    let path = c"/etc/motd".as_ptr() as usize;
    let fd = syscall(nr::OPENAT, [AT_FDCWD, path, O_RDWR, 0, 0, 0]);
    check(fd >= 0, "open");
    let fd = fd as usize;
    let mut buf = [0u8; 64];
    let at = buf.as_mut_ptr() as usize;
    if let Some(word) = arg(1) {
        check(word.len() <= buf.len(), "a word");
        for (to, from) in buf.iter_mut().zip(word.iter().rev()) {
            *to = *from;
        }
        let n = syscall(nr::WRITE, [fd, at, word.len(), 0, 0, 0]);
        check(n == word.len() as isize, "write");
    } else {
        let n = syscall(nr::READ, [fd, at, buf.len(), 0, 0, 0]);
        check(n >= 0, "read");
        print(&buf[..n as usize]);
    }
    print(b" ready\n");
    loop {
        sleep_ns(3_600_000_000_000);
    }
}

rhizo_cells::entry!(main);
