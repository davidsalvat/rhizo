//! A cell with a volume at `/v` (spec `volumes`), which it waits for, in
//! one of these modes:
//!
//! - `keep`: writes 100 KiB into `/v/kept`, calls `fsync` and prints
//!   `kept`;
//! - `find`: with the volume read-only, reads `/v/kept` back, tries to open
//!   it for writing (`EROFS`), and prints `found`;
//! - `large N`: writes N MiB into `/v/large`, calls `fsync`, reads them back
//!   and prints `large ok`;
//! - `change`: as `keep` without `fsync`, prints `changed` and sleeps until
//!   it is ended;
//! - `rounds [N]`: fills the 64 blocks of `/v/rounds`; then N times, or
//!   until there is a file `/go`, writes the next of them, calls `fsync`,
//!   reads the block back and sleeps up to 0.2 ms, printing `going` after
//!   the first; prints `rounds ok`, or `eio` once a call fails with `EIO`, and
//!   then makes sure that every call on the file does;
//! - `missing`: fills two buffers, prints `ready` and waits for a file `/go`
//!   too; then writes one buffer into `/v/missing`, calls `fsync`, reads it
//!   into the other and prints `moved`;
//! - `burst`: writes 100 KiB into `/v/burst`, calls `fsync`, prints `ready`
//!   and waits for a file `/go`; then writes 1 MiB there, more than a
//!   volume's requests carry at once, calls `fsync` and prints `burst`, or
//!   `eio` if a call failed with `EIO`;
//! - `across`: reads half of `/v/across`, removes `/v/gone` while it is open,
//!   works in `/v`, prints `ready` and waits for `/go`; then reads the rest,
//!   the removed file and its directory, and prints `across`, or `loaded`
//!   if the removed file alone fails with `EIO`, or `lost` if nothing of the
//!   volume is left (`EIO`, an empty directory);
//! - `share`: writes the first half of `/v/shared`, prints `ready` and waits
//!   for `/go`; then writes the second half, makes `/v/written` and prints
//!   `wrote`; or, a copy, whose changes all fail with `EROFS`, reads that
//!   half once `/v/written` is there and prints `only reads`; or prints
//!   `lost` on `EIO`;
//! - `probe`: hostile: twice, prints `ready`, waits for `/go0`, then `/go1`,
//!   and prints what the volume told it: the blocks and files it took until
//!   refused, and a sum of its list of names. Each time it also checks that
//!   a file made longer reads as zeros, and that a full volume takes a block
//!   written over another;
//! - `fills [N]`: writes blocks to the end of `/v/full` until refused, prints
//!   how many it has and the error, and does so N times more on the same
//!   descriptor, each once there is a file `/go0`, `/go1`; then calls `fsync`;
//! - `full`: reads `/v/full`, checks every block and prints how many it has;
//! - `watch`: reads `/v/full` over and over and checks every block, printing
//!   `reading` after the first time, until there is a file `/go`; then once
//!   more, and prints how many blocks it has;
//! - `flood`: hostile: fills and empties the volume, in blocks and in files,
//!   with an `fsync` after each, without end; prints a dot per round;
//! - `storm`: hostile: 32 threads each write a block and call `fsync`
//!   without end; prints `storming` once all were started;
//! - `hits`: reads 64 blocks of `/v/hits`, prints `ready` and sleeps until
//!   it is woken; then reads one of them 1,000 times;
//! - `speed`: writes and reads `/v/speed`, 64 MiB, makes 8,192 files, prints
//!   how long the file took in nanoseconds (all of it written and read in
//!   order, then the mean of 256 reads and of 256 writes with an `fsync`, of
//!   a block each) and sleeps until it is ended.
//! - `write N`: writes N MiB into `/v/write` in order, calls `fsync` and
//!   prints how long that took in nanoseconds;
//! - `dataset`: writes 1 GiB into `/v/dataset`, calls `fsync`, prints
//!   `written` and sleeps until it is ended;
//! - `part`: reads the first block of `/v/dataset`, prints `ready` and sleeps
//!   until it is woken, as its copies are; then reads the hundredth of the
//!   file that `/part` says, checks every word, prints `read` and sleeps until it is ended;
//! - `zeros`: as `part`, with no volume and `/dev/zero` for the file.
//!
//! `rounds` in a copy prints `only reads` at its first write, having read
//! what its source wrote there last or since.
//!
//! Any other outcome prints what failed and exits with 1.
#![no_std]
#![no_main]

use core::sync::atomic::AtomicU32;
use rhizo_cells::{arg, check, now_ns, nr, number, print, sleep_ns, spawn_thread, syscall};

#[cfg(target_arch = "aarch64")]
const FSYNC: usize = 82;
#[cfg(target_arch = "aarch64")]
const UNLINKAT: usize = 35;
#[cfg(target_arch = "aarch64")]
const CHDIR: usize = 49;
#[cfg(target_arch = "aarch64")]
const FTRUNCATE: usize = 46;
#[cfg(target_arch = "aarch64")]
const GETDENTS64: usize = 61;
#[cfg(target_arch = "x86_64")]
const FSYNC: usize = 74;
#[cfg(target_arch = "x86_64")]
const UNLINKAT: usize = 263;
#[cfg(target_arch = "x86_64")]
const CHDIR: usize = 80;
#[cfg(target_arch = "x86_64")]
const FTRUNCATE: usize = 77;
#[cfg(target_arch = "x86_64")]
const GETDENTS64: usize = 217;

const AT_FDCWD: usize = -100isize as usize;
const O_RDWR: usize = 2;
const O_CREAT: usize = 0o100;
const ENOENT: isize = -2;
const EIO: isize = -5;
const EROFS: isize = -30;

const BLOCK: usize = 4096;
/// What one call moves.
const PIECE: usize = 100 << 10;

fn open(path: &core::ffi::CStr, flags: usize) -> isize {
    let path = path.as_ptr() as usize;
    syscall(nr::OPENAT, [AT_FDCWD, path, flags, 0o644, 0, 0])
}

fn made(path: &core::ffi::CStr) -> usize {
    let fd = open(path, O_RDWR | O_CREAT);
    check(fd >= 0, "open a new file");
    fd as usize
}

fn pwrite(fd: usize, data: &[u8], at: usize) -> isize {
    let from = data.as_ptr() as usize;
    syscall(nr::PWRITE64, [fd, from, data.len(), at, 0, 0])
}

fn pread(fd: usize, data: &mut [u8], at: usize) -> isize {
    let to = data.as_mut_ptr() as usize;
    syscall(nr::PREAD64, [fd, to, data.len(), at, 0, 0])
}

/// Reads on from the descriptor's offset.
fn read(fd: usize, data: &mut [u8]) -> isize {
    let to = data.as_mut_ptr() as usize;
    syscall(nr::READ, [fd, to, data.len(), 0, 0, 0])
}

fn fsync(fd: usize) -> isize {
    syscall(FSYNC, [fd, 0, 0, 0, 0, 0])
}

fn ftruncate(fd: usize, size: usize) -> isize {
    syscall(FTRUNCATE, [fd, size, 0, 0, 0, 0])
}

/// The file's word at `at`.
fn word(at: usize) -> u64 {
    (at as u64 / 8).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

fn fill(data: &mut [u8], at: usize) {
    for (i, w) in data.as_chunks_mut().0.iter_mut().enumerate() {
        *w = word(at + 8 * i).to_le_bytes();
    }
}

fn filled(data: &[u8], at: usize) -> bool {
    let mut words = data.as_chunks().0.iter().enumerate();
    words.all(|(i, w)| *w == word(at + 8 * i).to_le_bytes())
}

fn write_pieces(fd: usize, pieces: usize, sync: bool) {
    let mut data = [0; PIECE];
    for at in (0..pieces).map(|i| i * PIECE) {
        fill(&mut data, at);
        check(pwrite(fd, &data, at) == PIECE as isize, "a whole write");
    }
    check(!sync || fsync(fd) == 0, "fsync");
}

fn read_pieces(fd: usize, pieces: usize) {
    let mut data = [0; PIECE];
    for at in (0..pieces).map(|i| i * PIECE) {
        check(pread(fd, &mut data, at) == PIECE as isize, "a whole read");
        check(filled(&data, at), "what was written");
    }
}

/// Blocks of `/v/rounds`: round `i` writes block `i % PLACES`.
const PLACES: usize = 64;

/// The round that wrote `data`, read at `at` in round `i`: one that writes
/// this block, and no earlier than `from`.
fn round_of(data: &[u8; BLOCK], at: usize, i: usize, from: usize) -> usize {
    let mut rounds = (0..).map(|laps| i % PLACES + laps * PLACES);
    let first = &data[..8];
    let round = rounds.find(|r| filled(first, at + r * 8) || *r > i + (1 << 20));
    let round = round.unwrap_or_default();
    check(filled(data, at + round * 8), "a block as a round wrote it");
    check(round >= from, "no block older than the round before");
    round
}

fn rounds(n: Option<usize>) {
    let fd = made(c"/v/rounds");
    let (mut data, mut back) = ([0; BLOCK], [0; BLOCK]);
    for i in 0..PLACES {
        fill(&mut data, i * BLOCK + i * 8);
        let wrote = pwrite(fd, &data, i * BLOCK);
        check(wrote == BLOCK as isize, "a whole write");
    }
    let mut overtaken = false;
    for i in PLACES.. {
        if n.map_or_else(|| open(c"/go", 0) >= 0, |n| i == PLACES + n) {
            break;
        }
        // Whoever starts it makes `/go` within a few rounds.
        check(n.is_some() || i < 2000, "told to stop");
        let at = i % PLACES * BLOCK;
        fill(&mut data, at + i * 8);
        let calls = [
            pwrite(fd, &data, at) - BLOCK as isize,
            fsync(fd),
            pread(fd, &mut back, at) - BLOCK as isize,
        ];
        if calls[0] == EROFS - BLOCK as isize {
            check(fsync(fd) == 0, "fsync of a copy");
            check(calls[2] == 0, "a copy reads");
            round_of(&back, at, i, i - PLACES);
            print(b"only reads\n");
            return;
        }
        if calls.iter().any(|&c| c == EIO || c == EIO - BLOCK as isize) {
            check(pwrite(fd, &data, at) == EIO, "EIO from a write");
            check(fsync(fd) == EIO, "EIO from fsync");
            check(pread(fd, &mut back, at) == EIO, "EIO from a read");
            print(b"eio\n");
            return;
        }
        check(calls == [0; 3], "a round");
        // A copy made since the write may find its source a lap ahead.
        overtaken |= round_of(&back, at, i, i) != i;
        if i == PLACES {
            print(b"going\n");
        }
        sleep_ns(i as u64 % 40 * 5_000);
    }
    check(!overtaken, "the block of each round");
    print(b"rounds ok\n");
}

fn wait_for(path: &core::ffi::CStr) {
    while open(path, 0) < 0 {
        sleep_ns(100_000);
    }
}

fn missing() {
    let (mut data, mut back) = ([0; PIECE], [0; PIECE]);
    fill(&mut data, 0);
    fill(&mut back, PIECE);
    print(b"ready\n");
    wait_for(c"/go");
    let fd = made(c"/v/missing");
    check(pwrite(fd, &data, 0) == PIECE as isize, "a whole write");
    check(fsync(fd) == 0, "fsync");
    check(pread(fd, &mut back, 0) == PIECE as isize, "a whole read");
    check(filled(&back, 0), "what was written");
    print(b"moved\n");
}

fn unlink(path: &core::ffi::CStr) -> isize {
    let path = path.as_ptr() as usize;
    syscall(UNLINKAT, [AT_FDCWD, path, 0, 0, 0, 0])
}

fn share() {
    let (mut data, mut back) = ([0; BLOCK], [0; BLOCK]);
    let removed = unlink(c"/v/written");
    check(removed == 0 || removed == ENOENT, "unlink");
    let file = made(c"/v/shared");
    check(ftruncate(file, 0) == 0, "ftruncate");
    fill(&mut data, 0);
    check(pwrite(file, &data, 0) == BLOCK as isize, "a whole write");
    print(b"ready\n");
    wait_for(c"/go");
    fill(&mut data, BLOCK);
    match pwrite(file, &data, BLOCK) {
        EIO => return print(b"lost\n"),
        EROFS => {}
        n => {
            check(n == BLOCK as isize, "a whole write");
            made(c"/v/written");
            return print(b"wrote\n");
        }
    }
    check(ftruncate(file, 0) == EROFS, "EROFS from ftruncate");
    check(unlink(c"/v/shared") == EROFS, "EROFS from unlink");
    let new = open(c"/v/new", O_RDWR | O_CREAT);
    check(new == EROFS, "EROFS for a new file");
    check(open(c"/v/shared", O_RDWR) == EROFS, "EROFS from open");
    wait_for(c"/v/written");
    for at in [0, BLOCK] {
        let n = pread(file, &mut back, at);
        check(n == BLOCK as isize, "a whole read");
        check(filled(&back, at), "what the source wrote");
    }
    check(fsync(file) == 0, "fsync");
    print(b"only reads\n");
}

fn across() {
    let (mut data, mut back) = ([0; BLOCK], [0; BLOCK]);
    let (file, gone) = (made(c"/v/across"), made(c"/v/gone"));
    for at in [0, BLOCK] {
        fill(&mut data, at);
        check(pwrite(file, &data, at) == BLOCK as isize, "a whole write");
    }
    check(read(file, &mut back) == BLOCK as isize, "half the file");
    check(filled(&back, 0), "its first half");
    check(pwrite(gone, &data, 0) == BLOCK as isize, "a whole write");
    check(unlink(c"/v/gone") == 0, "unlink");
    let path = c"/v".as_ptr() as usize;
    check(syscall(CHDIR, [path, 0, 0, 0, 0, 0]) == 0, "chdir");
    print(b"ready\n");
    wait_for(c"/go");
    let n = read(file, &mut back);
    if n == EIO {
        check(
            pread(gone, &mut back, 0) == EIO,
            "EIO from the file removed",
        );
        check(fsync(file) == EIO, "EIO from fsync");
        check(open(c"across", 0) == ENOENT, "an empty directory");
        print(b"lost\n");
        return;
    }
    check(n == BLOCK as isize, "the rest of the file");
    check(filled(&back, BLOCK), "its second half");
    check(read(file, &mut back) == 0, "the end of the file");
    let removed = pread(gone, &mut back, 0);
    if removed != EIO {
        check(removed == BLOCK as isize, "the file removed");
        check(filled(&back, BLOCK), "what it held");
    }
    check(
        open(c"across", 0) >= 0,
        "a name in the directory it works in",
    );
    check(open(c"gone", 0) == ENOENT, "no name of the file removed");
    check(fsync(file) == 0, "fsync");
    print(match removed {
        EIO => b"loaded\n",
        _ => b"across\n",
    });
}

/// Prints ` key=n`.
fn field(key: &[u8], mut n: usize) {
    let mut digits = [0; 20];
    let mut at = digits.len();
    while n > 0 || at == digits.len() {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    print(b" ");
    print(key);
    print(b"=");
    print(&digits[at..]);
}

fn close(fd: usize) {
    syscall(nr::CLOSE, [fd, 0, 0, 0, 0, 0]);
}

/// Writes blocks from the `from`th on to the end of `fd` until one is
/// refused: how many it has, and the error.
fn fill_blocks(fd: usize, from: usize) -> (usize, isize) {
    let mut data = [0; BLOCK];
    let page = data.as_ptr() as usize % BLOCK;
    if page == 0 { print(b"ALIGNED\n"); }
    for i in from.. {
        fill(&mut data, i * BLOCK);
        let n = pwrite(fd, &data, i * BLOCK);
        if n != BLOCK as isize {
            return (i, n);
        }
    }
    unreachable!()
}

/// The `i`th file of many.
fn nth(i: usize) -> [u8; 9] {
    let digit = |by: usize| b'0' + (i / by % 10) as u8;
    let digits = [digit(1000), digit(100), digit(10), digit(1)];
    let mut name = *b"/v/f0000\0";
    name[4..8].copy_from_slice(&digits);
    name
}

fn path(name: &[u8; 9]) -> &core::ffi::CStr {
    core::ffi::CStr::from_bytes_with_nul(name).unwrap_or_default()
}

/// Makes files until one is refused: how many, and the error.
fn fill_files() -> (usize, isize) {
    for i in 0.. {
        match open(path(&nth(i)), O_RDWR | O_CREAT) {
            fd @ 0.. => close(fd as usize),
            e => return (i, e),
        }
    }
    unreachable!()
}

fn remove_files(n: usize) {
    for i in 0..n {
        check(unlink(path(&nth(i))) == 0, "unlink");
    }
}

/// Prints ` key=n`, how many of `data` are not zero, and the first of them
/// with its word.
fn wrong(key: &[u8], data: &[u8; BLOCK]) {
    field(key, data.iter().filter(|&&b| b != 0).count());
    if let Some(first) = data.iter().position(|&b| b != 0) {
        field(b"first", first);
        let mut word = [0; 8];
        word.copy_from_slice(&data[first & !7..][..8]);
        field(b"word", u64::from_le_bytes(word) as usize);
    }
}

/// Checks that the block of `fd` at `at` reads whole and as zeros. If not,
/// prints what it read, twice (whether it was the read or the memory), and
/// what it was compared with, a page every cell of this program maps. If all
/// that is right, a register was not.
fn zeros(fd: usize, back: &mut [u8; BLOCK], at: usize) {
    static ZEROS: [u8; BLOCK] = [0; BLOCK];
    let n = pread(fd, back, at);
    if n == BLOCK as isize && *back == ZEROS {
        return;
    }
    field(b"at", at);
    for n in [Some(n), None] {
        match n.unwrap_or_else(|| pread(fd, back, at)) {
            n @ 0.. => field(b"read", n as usize),
            n => field(b"errno", n.unsigned_abs()),
        }
        wrong(b"wrong", back);
        wrong(b"zeros", &ZEROS);
    }
    check(false, "zeros");
}

fn probe() {
    let (mut data, mut back) = ([0; BLOCK], [0; BLOCK]);
    for go in [c"/go0", c"/go1"] {
        print(b"ready\n");
        wait_for(go);
        let fd = made(c"/v/full");
        check(ftruncate(fd, 8 * BLOCK) == 0, "ftruncate");
        for i in 0..8 {
            zeros(fd, &mut back, i * BLOCK);
        }
        let (blocks, error) = fill_blocks(fd, 0);
        field(b"blocks", blocks);
        field(b"errno", error.unsigned_abs());
        fill(&mut data, 7);
        check(
            pwrite(fd, &data, 0) == BLOCK as isize,
            "a block over another",
        );
        check(fsync(fd) == 0, "fsync");
        for (at, from) in [(0, 7), ((blocks - 1) * BLOCK, (blocks - 1) * BLOCK)] {
            check(pread(fd, &mut back, at) == BLOCK as isize, "a whole read");
            check(filled(&back, from), "what was written");
        }
        close(fd);
        check(unlink(c"/v/full") == 0, "unlink");

        let (files, error) = fill_files();
        field(b"files", files);
        field(b"errno", error.unsigned_abs());
        let dir = open(c"/v", 0) as usize;
        let mut sum = 0usize;
        loop {
            let to = back.as_mut_ptr() as usize;
            let n = syscall(GETDENTS64, [dir, to, BLOCK, 0, 0, 0]);
            check(n >= 0, "getdents64");
            if n == 0 {
                break;
            }
            for &b in &back[..n as usize] {
                sum = sum.wrapping_mul(31).wrapping_add(b.into());
            }
        }
        field(b"names", sum);
        close(dir);
        remove_files(files);
        print(b"\n");
    }
}

fn fills(more: usize) {
    let fd = made(c"/v/full");
    let mut blocks = 0;
    let goes = [None, Some(c"/go0"), Some(c"/go1")];
    for go in &goes[..=more] {
        if let Some(go) = go {
            wait_for(go);
        }
        let error;
        (blocks, error) = fill_blocks(fd, blocks);
        field(b"blocks", blocks);
        field(b"errno", error.unsigned_abs());
        print(b"\n");
    }
    check(fsync(fd) == 0, "fsync");
}

/// Checks every block of `/v/full`: how many it has.
fn read_full() -> usize {
    let fd = open(c"/v/full", 0);
    check(fd >= 0, "open");
    let (mut back, mut blocks) = ([0; BLOCK], 0);
    loop {
        let read = pread(fd as usize, &mut back, blocks * BLOCK);
        if read != BLOCK as isize {
            if read != 0 {
                print(b"GOT");
                field(b"read", read.unsigned_abs());
                field(b"negative", (read < 0) as usize);
                field(b"block", blocks);
                print(b"\n");
            }
            check(read == 0, "the end of the file");
            close(fd as usize);
            return blocks;
        }
        check(filled(&back, blocks * BLOCK), "what was written");
        blocks += 1;
    }
}

fn full() {
    field(b"blocks", read_full());
    print(b"\n");
}

fn watch() {
    read_full();
    print(b"reading\n");
    while open(c"/go", 0) < 0 {
        read_full();
    }
    full();
}

fn flood() {
    loop {
        let fd = made(c"/v/flood");
        fill_blocks(fd, 0);
        check(fsync(fd) == 0, "fsync");
        check(unlink(c"/v/flood") == 0, "unlink");
        let (files, _) = fill_files();
        check(fsync(fd) == 0, "fsync");
        remove_files(files);
        check(fsync(fd) == 0, "fsync");
        close(fd);
        print(b".");
    }
}

const THREADS: usize = 32;
const STACK: usize = 16 << 10;

extern "C" fn stormer(i: usize) -> usize {
    static DATA: [u8; BLOCK] = [7; BLOCK];
    let fd = made(c"/v/storm");
    loop {
        let wrote = pwrite(fd, &DATA, i * BLOCK);
        check(wrote == BLOCK as isize, "a whole write");
        check(fsync(fd) == 0, "fsync");
    }
}

fn storm() {
    static TID: AtomicU32 = AtomicU32::new(0);
    let stacks = syscall(nr::MMAP, [0, THREADS * STACK, 3, 0x22, usize::MAX, 0]);
    check(stacks > 0, "mmap");
    for i in 1..THREADS {
        let top = stacks as usize + i * STACK;
        check(spawn_thread(stormer, i, top, 0, &TID) > 0, "clone");
    }
    print(b"storming\n");
    stormer(0);
}

fn hits() {
    let mut data = [7; BLOCK];
    let fd = made(c"/v/hits");
    for i in 0..64 {
        check(pwrite(fd, &data, i * BLOCK) == BLOCK as isize, "pwrite");
    }
    check(fsync(fd) == 0, "fsync");
    print(b"ready\n");
    sleep_ns(1_000_000_000_000);
    for i in 0..1000 {
        let n = pread(fd, &mut data, i % 64 * BLOCK);
        check(n == BLOCK as isize, "pread");
    }
}

fn speed() {
    const PIECES: usize = (64 << 20) / PIECE;
    let mut data = [7; PIECE];
    let fd = made(c"/v/speed");
    let start = now_ns();
    for i in 0..PIECES {
        let n = pwrite(fd, &data, i * PIECE);
        check(n == PIECE as isize, "write in order");
    }
    check(fsync(fd) == 0, "fsync");
    let written = now_ns();
    for i in 0..PIECES {
        let n = pread(fd, &mut data, i * PIECE);
        check(n == PIECE as isize, "read in order");
    }
    let read = now_ns();
    // Far apart, and none among the last that were read.
    let block = &mut data[..BLOCK];
    for i in 0..256 {
        let n = pread(fd, block, i * 31 * BLOCK);
        check(n == BLOCK as isize, "read a block");
    }
    let one = now_ns();
    for i in 0..256 {
        let n = pwrite(fd, block, i * 31 * BLOCK);
        check(n == BLOCK as isize, "write a block");
        check(fsync(fd) == 0, "fsync a block");
    }
    let synced = now_ns();
    fill_files();
    check(fsync(fd) == 0, "fsync the files");
    field(b"write_ns", (written - start) as usize);
    field(b"scan_ns", (read - written) as usize);
    field(b"read_ns", (one - read) as usize / 256);
    field(b"fsync_ns", (synced - one) as usize / 256);
    print(b"\n");
    sleep_ns(1_000_000_000_000);
}

#[inline(never)] // its buffer is not for the other modes
fn write(mib: usize) {
    let data = [7; LOAD];
    let fd = made(c"/v/write");
    let start = now_ns();
    for at in (0..mib << 20).step_by(LOAD) {
        check(pwrite(fd, &data, at) == LOAD as isize, "write in order");
    }
    check(fsync(fd) == 0, "fsync");
    field(b"write_ns", (now_ns() - start) as usize);
    print(b"\n");
}

/// What one call of the dataset's cells moves, and how many make 1 GiB.
const LOAD: usize = 128 << 10;
const LOADS: usize = (1 << 30) / LOAD;

#[inline(never)] // its buffer is not for the other modes
fn dataset() {
    let mut data = [0; LOAD];
    let fd = made(c"/v/dataset");
    for at in (0..LOADS).map(|i| i * LOAD) {
        fill(&mut data, at);
        check(pwrite(fd, &data, at) == LOAD as isize, "a whole write");
    }
    check(fsync(fd) == 0, "fsync");
    print(b"written\n");
    sleep_ns(1_000_000_000_000);
}

/// Reads a hundredth of the file at `path`, which `right` checks.
#[inline(never)]
fn part(path: &core::ffi::CStr, right: fn(&[u8], usize) -> bool) {
    let mut data = [1; LOAD];
    let first = open(path, 0);
    check(first >= 0, "open");
    let n = pread(first as usize, &mut data[..BLOCK], 0);
    check(n == BLOCK as isize, "a whole read");
    check(right(&data[..BLOCK], 0), "the first block");
    close(first as usize);
    print(b"ready\n");
    sleep_ns(1_000_000_000_000);
    let mut digits = [0; 2];
    let which = open(c"/part", 0);
    check(which >= 0 && read(which as usize, &mut digits) > 0, "part");
    let which = number(&digits);
    let fd = open(path, 0);
    check(fd >= 0, "open");
    for at in (which * LOADS / 100..(which + 1) * LOADS / 100).map(|i| i * LOAD) {
        let n = pread(fd as usize, &mut data, at);
        check(n == LOAD as isize, "a whole read");
        check(right(&data, at), "what was written");
    }
    print(b"read\n");
    sleep_ns(1_000_000_000_000);
}

fn main() -> i32 {
    let n = arg(2).map_or(0, number);
    if arg(1) == Some(b"zeros") {
        part(c"/dev/zero", |data, _| data.iter().all(|&b| b == 0));
        return 0;
    }
    if arg(1) == Some(b"missing") {
        missing();
        return 0;
    }
    wait_for(c"/v");
    match arg(1) {
        Some(b"keep") => {
            write_pieces(made(c"/v/kept"), 1, true);
            print(b"kept\n");
        }
        Some(b"find") => {
            let fd = open(c"/v/kept", 0);
            check(fd >= 0, "open the file kept");
            read_pieces(fd as usize, 1);
            check(open(c"/v/kept", O_RDWR) == EROFS, "EROFS");
            print(b"found\n");
        }
        Some(b"large") => {
            let pieces = (n << 20) / PIECE;
            let fd = made(c"/v/large");
            write_pieces(fd, pieces, true);
            read_pieces(fd, pieces);
            print(b"large ok\n");
        }
        Some(b"change") => {
            write_pieces(made(c"/v/kept"), 1, false);
            print(b"changed\n");
            loop {
                sleep_ns(1_000_000_000);
            }
        }
        Some(b"rounds") => rounds(arg(2).map(number)),
        Some(b"burst") => {
            unlink(c"/v/burst"); // an earlier cell's: writing over it reads
            let fd = made(c"/v/burst");
            write_pieces(fd, 1, true);
            print(b"ready\n");
            wait_for(c"/go");
            let data = [0; PIECE];
            let mut written = (0..10).map(|i| pwrite(fd, &data, i * PIECE));
            if written.any(|n| n == EIO) || fsync(fd) == EIO {
                print(b"eio\n");
            } else {
                print(b"burst\n");
            }
        }
        Some(b"across") => across(),
        Some(b"share") => share(),
        Some(b"probe") => probe(),
        Some(b"fills") => fills(n),
        Some(b"full") => full(),
        Some(b"watch") => watch(),
        Some(b"flood") => flood(),
        Some(b"storm") => storm(),
        Some(b"hits") => hits(),
        Some(b"speed") => speed(),
        Some(b"write") => write(n),
        Some(b"dataset") => dataset(),
        Some(b"part") => part(c"/v/dataset", filled),
        _ => check(false, "a mode"),
    }
    0
}

rhizo_cells::entry!(main);
