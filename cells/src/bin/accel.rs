//! Accelerator sessions (change `add-accelerators`, task 1.4): a cell
//! chats with a model through `/run/rhizo/accel/<label>`, each turn one
//! message (`max:u32` then its tokens, little endian) and each answer one
//! message (`0:u32` then the tokens, or a Linux error number alone).
//!
//! - `chat LABEL`: opens a session on its handle `LABEL`, sends the turn
//!   (max 8; tokens 1, 2, 3) and prints `tokens T...`, then a turn with no
//!   tokens (max 4) and prints `more T...`; then a turn of max 1000 and
//!   prints `big E` (its answer's error number, 0 for none); opens a
//!   second session and prints `second E` (0 if it opened); then one more
//!   turn (max 2) on the first and prints `after T...`;
//! - `fork LABEL`: opens a session on its handle `LABEL`, sends a turn of
//!   4,096 tokens that generates none, prints `ready`, then at once a
//!   turn (max 8; token 5) and prints `tokens T...`: the host forks it
//!   there, whether its turn is sent yet or not;
//! - `resume LABEL`: as `fork`, but waits for a line on its standard
//!   input after `ready` (the host suspends and resumes it there) before
//!   its turn;
//! - `queue LABEL`: as `resume`, but sends its turn before it waits, and
//!   prints `sent` then; it reads the answer after the line;
//! - `retry LABEL`: as `queue`, but sends its turn again if it is answered
//!   `EIO`;
//! - `again LABEL`: as `resume`, but sends its turn a second time if it is
//!   answered with a failure;
//! - `bytes LABEL`: as `resume`, but its context's tokens are bytes, which
//!   a hosted model takes too;
//! - `refused LABEL`: as `resume`, but first sends its turn twice with a
//!   `max` ([`OVER`]) past its handle's memory, and prints `failed E` for each (its
//!   answer's error number, 0 for none) before it waits;
//! - `long LABEL`: as `resume`, but its context is two turns of 4,096
//!   tokens (the session the accelerator benchmarks fork and restore);
//! - `huge LABEL`: as `resume`, but its context is 65 such turns, more
//!   token ids than one frame to the broker holds;
//! - `parts LABEL`: as `again`, but its context is nine such turns;
//! - `await LABEL`: as `resume`, but waits until `/run/rhizo/cell/go` is
//!   there (looking every millisecond, at most a minute of its own time)
//!   instead of a line: the host saves it, loads it into another VM and
//!   grants it `go` there;
//! - `hosted LABEL`: opens a session on its handle `LABEL`, on a hosted
//!   model whose tokens are bytes, sends a turn of a long prompt that
//!   generates none (max 0), starting with 16 random hex digits, prints
//!   `ready HEX` with them, waits for a line on its standard input (the
//!   host forks it there), then a turn with neither tokens nor `max`,
//!   then a turn (max 8; `Copy?`), and prints `said TEXT`;
//! - `bench LABEL`: times its turns (change `add-accelerators`, task
//!   1.6) and prints `open_ns=N token_ns=N`: a first session held open
//!   (the kernel keeps its connection to the broker while one is), then
//!   [`OPENS`] times a second session opened, answering a first empty
//!   turn (max 0, no tokens: the broker's `Open` alone) and closed, and [`TOKENS`] one-token turns (max 1; one token) on the
//!   first; each figure the minimum over [`ROUNDS`] rounds of each
//!   round's median;
//! - `most LABEL`: sends at once a turn, two whose `max` no answer can
//!   carry and another turn, and checks that the two are answered `EINVAL`
//!   in their places and leave nothing, against a second session without
//!   them; then a turn for as many tokens as an answer carries; prints
//!   `most N`, the tokens it got;
//! - `whole LABEL`: sends [`WHOLE`] turns for as many tokens as an answer
//!   carries, prints `sent`, waits for a line, reads their answers and
//!   prints `whole N`, how many came whole;
//! - `flood LABEL`: sends turns, each for another number of tokens than the
//!   last, [`FULL`] of them however long the broker takes to answer, and
//!   then until its descriptor takes no more for 300 ms, prints `sent N` and
//!   waits for a line; reads an answer for each, those of a failure
//!   after the others, takes one more turn, and prints `answered N failed
//!   N`;
//! - `stuck LABEL`: prints `open` and sends turns, reading no answer, until
//!   a send fails, and prints `refused E`, its error number;
//! - `none LABEL PORT ADDR`: opens `/run/rhizo/accel/LABEL` and connects a
//!   TCP socket to ADDR:PORT, the broker's address, and prints `open E
//!   connect E`, each an error number (0 for none).
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, loopback, now_ns, nr, number, print, syscall, tcp_socket};

/// Most tokens a turn of this cell carries.
const TURN_MAX: usize = 4096;

const AT_FDCWD: usize = -100isize as usize;
#[cfg(target_arch = "aarch64")]
const FACCESSAT: usize = 48;
#[cfg(target_arch = "x86_64")]
const FACCESSAT: usize = 269;
const O_RDWR: usize = 2;

fn print_number(n: usize) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    let mut n = n;
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    print(&digits[at..]);
}

/// Opens `/run/rhizo/accel/LABEL`: the descriptor, or the negated error.
fn open(label: &[u8]) -> isize {
    let mut path = [0u8; 96];
    let prefix = b"/run/rhizo/accel/";
    let len = prefix.len() + label.len();
    check(len < path.len(), "label length");
    path[..prefix.len()].copy_from_slice(prefix);
    path[prefix.len()..len].copy_from_slice(label);
    syscall(
        nr::OPENAT,
        [AT_FDCWD, path.as_ptr() as usize, O_RDWR, 0, 0, 0],
    )
}

/// Sends a turn of `max` and `tokens` on `fd` and reads its answer into
/// `out`: the tokens' count, or the error number it carries as `Err`.
fn turn(fd: usize, max: u32, tokens: &[u32], out: &mut [u32; 1024]) -> Result<usize, u32> {
    send(fd, max, tokens);
    answer(fd, out)
}

/// Sends a turn of `max` and `tokens` on `fd`.
fn send(fd: usize, max: u32, tokens: &[u32]) {
    check(tokens.len() <= TURN_MAX, "turn length");
    let mut msg = [0u8; 4 + 4 * TURN_MAX];
    msg[..4].copy_from_slice(&max.to_le_bytes());
    for (i, t) in tokens.iter().enumerate() {
        msg[4 + 4 * i..8 + 4 * i].copy_from_slice(&t.to_le_bytes());
    }
    let len = 4 + 4 * tokens.len();
    let sent = syscall(nr::WRITE, [fd, msg.as_ptr() as usize, len, 0, 0, 0]);
    check(sent == len as isize, "write a turn");
}

/// Reads the answer to a turn on `fd` into `out`: the tokens' count, or
/// the error number it carries as `Err`.
fn answer(fd: usize, out: &mut [u32; 1024]) -> Result<usize, u32> {
    let mut answer = [0u8; 4 + 4 * 1024];
    let n = syscall(
        nr::READ,
        [fd, answer.as_mut_ptr() as usize, answer.len(), 0, 0, 0],
    );
    check(n >= 4 && n % 4 == 0, "read an answer");
    let word = |i: usize| u32::from_le_bytes(answer[4 * i..4 * i + 4].try_into().unwrap());
    let status = word(0);
    if status != 0 {
        return Err(status);
    }
    let count = n as usize / 4 - 1;
    for (i, o) in out.iter_mut().take(count).enumerate() {
        *o = word(i + 1);
    }
    Ok(count)
}

fn print_tokens(what: &[u8], tokens: &[u32]) {
    print(what);
    for &t in tokens {
        print(b" ");
        print_number(t as usize);
    }
    print(b"\n");
}

fn chat(label: &[u8]) {
    let fd = open(label);
    check(fd >= 0, "open a session");
    let fd = fd as usize;
    let mut out = [0u32; 1024];
    let n = turn(fd, 8, &[1, 2, 3], &mut out);
    check(n == Ok(8), "eight tokens");
    print_tokens(b"tokens", &out[..8]);
    let n = turn(fd, 4, &[], &mut out);
    check(n == Ok(4), "four more");
    print_tokens(b"more", &out[..4]);
    let big = turn(fd, 1000, &[], &mut out).err().unwrap_or(0);
    print(b"big ");
    print_number(big as usize);
    print(b"\n");
    let second = open(label);
    print(b"second ");
    print_number(if second < 0 { -second as usize } else { 0 });
    print(b"\n");
    let n = turn(fd, 2, &[], &mut out);
    check(n == Ok(2), "two after");
    print_tokens(b"after", &out[..2]);
}

fn fork(label: &[u8]) {
    context(label, 1, Wait::No, Before::Nothing);
}

/// What `context` waits for after `ready`.
#[derive(Clone, Copy, PartialEq)]
enum Wait {
    No,
    /// A line on its standard input.
    Line,
    /// `/run/rhizo/cell/go`.
    Go,
}

/// What `context` does with its last turn before it waits.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    Nothing,
    /// Sends it and prints `sent`.
    Sent,
    /// As `Sent`, to send it again if it is answered `EIO`.
    Retried,
    /// Nothing, but sends it again if it is answered with a failure.
    Again,
    /// Sends it twice asking for more than its handle holds, and prints
    /// `failed` and the error number each time.
    Refused,
}

/// Sends a session on `LABEL` `rounds` turns of 4,096 tokens that
/// generate none, prints `ready`, waits as `wait` says, then takes a turn
/// (max 8; token 5) and prints its tokens; `before` says what it does with
/// that turn before it waits.
fn context(label: &[u8], rounds: u32, wait: Wait, before: Before) {
    let fd = open(label);
    check(fd >= 0, "open a session");
    turns(fd as usize, rounds, wait, before, 8, IDS);
}

/// As `context` waiting for a line, its last turn of `max`: 0 is answered
/// by no tokens, more than its handle holds by a failure.
fn last(label: &[u8], max: u32) {
    let fd = open(label);
    check(fd >= 0, "open a session");
    turns(fd as usize, 1, Wait::Line, Before::Nothing, max, IDS);
}

/// As `context` waiting for a line, its context of bytes.
fn bytes(label: &[u8]) {
    let fd = open(label);
    check(fd >= 0, "open a session");
    turns(fd as usize, 1, Wait::Line, Before::Nothing, 8, 256);
}

/// Opens a session on `LABEL`, prints `open` and waits for a line before
/// its first turn, then goes on as `context`.
fn opened(label: &[u8]) {
    let fd = open(label);
    check(fd >= 0, "open a session");
    print(b"open\n");
    line();
    turns(fd as usize, 1, Wait::No, Before::Nothing, 8, IDS);
}

/// A turn of `n` tokens at each line, `.` once answered.
fn beat(label: &[u8], n: usize) {
    let fd = open(label);
    check(fd >= 0, "open a session");
    let mut out = [0u32; 1024];
    let context = [7u32; TURN_MAX];
    check(
        turn(fd as usize, 0, &context[..1], &mut out) == Ok(0),
        "first",
    );
    print(b"ready\n");
    loop {
        line();
        check(
            turn(fd as usize, 0, &context[..n], &mut out) == Ok(0),
            "a turn",
        );
        print(b".");
    }
}

/// Waits for a line on standard input.
fn line() {
    let mut line = [0u8; 8];
    check(
        syscall(nr::READ, [0, line.as_mut_ptr() as usize, 8, 0, 0, 0]) > 0,
        "go",
    );
}

/// The ids of a context's tokens are below it.
const IDS: u32 = 32_000;

/// What `context` does on its session `fd`, its last turn of `max`, its
/// context's token ids below `ids`.
fn turns(fd: usize, rounds: u32, wait: Wait, before: Before, max: u32, ids: u32) {
    let mut out = [0u32; 1024];
    let mut context = [0u32; TURN_MAX];
    for round in 0..rounds {
        for (i, t) in context.iter_mut().enumerate() {
            *t = ((round as usize * TURN_MAX + i) as u32 * 7) % ids;
        }
        let answer = turn(fd, 0, &context, &mut out);
        if let Err(e) = answer {
            print(b"error ");
            print_number(e as usize);
            print(b"\n");
        }
        check(answer == Ok(0), "the context");
    }
    print(b"ready\n");
    match before {
        Before::Nothing | Before::Again => {}
        Before::Sent | Before::Retried => {
            send(fd, 8, &[5]);
            print(b"sent\n");
        }
        Before::Refused => {
            for _ in 0..2 {
                let e = turn(fd, OVER, &[5], &mut out).err().unwrap_or(0);
                print(b"failed ");
                print_number(e as usize);
                print(b"\n");
            }
        }
    }
    match wait {
        Wait::No => {}
        Wait::Line => line(),
        Wait::Go => {
            let go = b"/run/rhizo/cell/go\0";
            let ms: [usize; 2] = [0, 1_000_000];
            let there = || syscall(FACCESSAT, [AT_FDCWD, go.as_ptr() as usize, 0, 0, 0, 0]) == 0;
            let mut waited = 0;
            while !there() {
                check(waited < 60_000, "go within a minute");
                syscall(nr::NANOSLEEP, [ms.as_ptr() as usize, 0, 0, 0, 0, 0]);
                waited += 1;
            }
        }
    }
    let mut n = match before {
        Before::Sent | Before::Retried => answer(fd, &mut out),
        _ => turn(fd, max, &[5], &mut out),
    };
    if before == Before::Retried && n == Err(5) || before == Before::Again && n.is_err() {
        n = turn(fd, 8, &[5], &mut out);
    }
    check(n == Ok(8), "eight tokens");
    print_tokens(b"tokens", &out[..8]);
}

/// Most tokens an answer carries: a message of 64 KiB, its first word 0.
const ANSWER_MAX: u32 = (64 << 10) / 4 - 1;
/// A `max` past the memory of the handles whose tests need one, and that an
/// answer carries.
const OVER: u32 = 16_000;

fn most(label: &[u8]) {
    let [fd, other] = [0; 2].map(|_| open(label));
    check(fd >= 0 && other >= 0, "open two sessions");
    let (fd, other) = (fd as usize, other as usize);
    let mut out = [[0u32; 1024]; 4];
    send(fd, 8, &[1, 2, 3]);
    send(fd, ANSWER_MAX + 1, &[4]);
    send(fd, u32::MAX, &[4]);
    send(fd, 8, &[5]);
    check(answer(fd, &mut out[0]) == Ok(8), "the first turn");
    for _ in 0..2 {
        let refused = answer(fd, &mut out[1]);
        check(refused == Err(22), "EINVAL past what an answer carries");
    }
    check(answer(fd, &mut out[1]) == Ok(8), "the turn after them");
    check(turn(other, 8, &[1, 2, 3], &mut out[2]) == Ok(8), "alone");
    check(turn(other, 8, &[5], &mut out[3]) == Ok(8), "alone");
    check(out[..2] == out[2..], "they left something");
    send(fd, ANSWER_MAX, &[]);
    let mut all = [0u8; 64 << 10];
    let n = syscall(
        nr::READ,
        [fd, all.as_mut_ptr() as usize, all.len(), 0, 0, 0],
    );
    check(n >= 4 && all[..4] == [0; 4], "the longest answer");
    print(b"most ");
    print_number(n as usize / 4 - 1);
    print(b"\n");
}

/// Bytes of the prompt `hosted` sends before forks share it.
const PROMPT: usize = 800;

fn hosted(label: &[u8]) {
    let fd = open(label);
    check(fd >= 0, "open a session");
    let fd = fd as usize;
    let mut random = [0u8; 8];
    let got = syscall(nr::GETRANDOM, [random.as_mut_ptr() as usize, 8, 0, 0, 0, 0]);
    check(got == 8, "getrandom");
    let mut prompt = [0u32; PROMPT];
    let text = b" A long shared prompt.";
    for (i, t) in prompt.iter_mut().enumerate() {
        *t = match i {
            0..16 => {
                u32::from(b"0123456789abcdef"[usize::from(random[i / 2] >> (4 * (i % 2))) & 15])
            }
            _ => u32::from(text[i % text.len()]),
        };
    }
    let mut out = [0u32; 1024];
    check(turn(fd, 0, &prompt, &mut out) == Ok(0), "the prompt");
    print(b"ready ");
    let mut nonce = [0u8; 16];
    for (n, &t) in nonce.iter_mut().zip(&prompt) {
        *n = t as u8;
    }
    print(&nonce);
    print(b"\n");
    let mut line = [0u8; 8];
    check(
        syscall(nr::READ, [0, line.as_mut_ptr() as usize, 8, 0, 0, 0]) > 0,
        "go",
    );
    check(turn(fd, 0, &[], &mut out) == Ok(0), "an empty turn");
    let copy = b"Copy?".map(u32::from);
    let n = turn(fd, 8, &copy, &mut out);
    check(matches!(n, Ok(1..)), "an answer");
    let mut said = [0u8; 8];
    for (s, &t) in said.iter_mut().zip(&out[..n.unwrap_or(0)]) {
        *s = t as u8;
    }
    print(b"said ");
    print(&said[..n.unwrap_or(0).min(8)]);
    print(b"\n");
}

/// Sessions `bench` opens, and one-token turns it takes.
const OPENS: usize = 50;
const TOKENS: usize = 200;
/// Rounds each `bench` figure is split into.
const ROUNDS: usize = 5;

/// The minimum over [`ROUNDS`] consecutive rounds of each round's median.
fn robust(samples: &mut [u64]) -> u64 {
    let per = (samples.len() / ROUNDS).max(1);
    samples
        .chunks_mut(per)
        .take(ROUNDS)
        .map(|round| {
            round.sort_unstable();
            round[round.len() / 2]
        })
        .min()
        .unwrap_or(0)
}

fn bench(label: &[u8]) {
    let held = open(label);
    check(held >= 0, "open a session");
    let held = held as usize;
    let mut out = [0u32; 1024];
    check(turn(held, 0, &[1], &mut out) == Ok(0), "the first turn");
    let mut opens = [0u64; OPENS];
    for o in &mut opens {
        let t0 = now_ns();
        let fd = open(label);
        check(fd >= 0, "open a second session");
        check(
            turn(fd as usize, 0, &[], &mut out) == Ok(0),
            "an empty turn",
        );
        *o = now_ns() - t0;
        syscall(nr::CLOSE, [fd as usize, 0, 0, 0, 0, 0]);
    }
    let mut tokens = [0u64; TOKENS];
    for (i, t) in tokens.iter_mut().enumerate() {
        let t0 = now_ns();
        check(turn(held, 1, &[i as u32], &mut out) == Ok(1), "one token");
        *t = now_ns() - t0;
    }
    print(b"open_ns=");
    print_number(robust(&mut opens) as usize);
    print(b" token_ns=");
    print_number(robust(&mut tokens) as usize);
    print(b"\n");
}

fn none(label: &[u8], port: u16, ip: [u8; 4]) {
    let open = open(label);
    let c = tcp_socket(0);
    check(c >= 0, "socket");
    let mut addr = loopback(port);
    addr[4..8].copy_from_slice(&ip);
    let r = syscall(
        nr::CONNECT,
        [c as usize, addr.as_ptr() as usize, 16, 0, 0, 0],
    );
    print(b"open ");
    print_number(if open < 0 { -open as usize } else { 0 });
    print(b" connect ");
    print_number(if r < 0 { -r as usize } else { 0 });
    print(b"\n");
}

/// Turns `whole` sends: one more than the answers a queue holds.
const WHOLE: usize = 5;

fn whole(label: &[u8]) {
    let fd = open(label);
    check(fd >= 0, "open a session");
    let fd = fd as usize;
    for _ in 0..WHOLE {
        send(fd, ANSWER_MAX, &[]);
    }
    print(b"sent\n");
    line();
    let mut all = [0u8; 64 << 10];
    let read = [fd, all.as_mut_ptr() as usize, all.len(), 0, 0, 0];
    let mut whole = 0;
    for _ in 0..WHOLE {
        whole += usize::from(syscall(nr::READ, read) == all.len() as isize && all[..4] == [0; 4]);
    }
    print(b"whole ");
    print_number(whole);
    print(b"\n");
}

#[cfg(target_arch = "aarch64")]
const PPOLL: usize = 73;
#[cfg(target_arch = "x86_64")]
const PPOLL: usize = 271;

/// Tokens turn `i` of `flood` asks for.
fn asked(i: usize) -> u32 {
    1 + i as u32 % 7
}

/// Turns that a session takes of a cell that reads no answer: before them, a
/// descriptor that takes no more waits for the broker.
const FULL: usize = 128;

fn flood(label: &[u8]) {
    let fd = open(label);
    check(fd >= 0, "open a session");
    let fd = fd as usize;
    let flags = |f: usize| check(syscall(nr::FCNTL, [fd, 4, f, 0, 0, 0]) == 0, "F_SETFL");
    flags(0o4000); // O_NONBLOCK
    let mut sent = 0;
    loop {
        let turn = asked(sent).to_le_bytes();
        match syscall(nr::WRITE, [fd, turn.as_ptr() as usize, 4, 0, 0, 0]) {
            4 => {
                sent += 1;
                continue;
            }
            e => check(e == -11, "EAGAIN from a full queue"),
        }
        // `struct pollfd`: POLLOUT.
        let poll = [fd as u32, 4];
        let wait: [usize; 2] = [0, 300_000_000];
        let wait = match sent < FULL {
            true => 0, // No time limit.
            false => wait.as_ptr() as usize,
        };
        if syscall(PPOLL, [poll.as_ptr() as usize, 1, wait, 0, 8, 0]) == 0 {
            break;
        }
    }
    print(b"sent ");
    print_number(sent);
    print(b"\n");
    line();
    flags(0);
    let mut out = [0u32; 1024];
    let mut answered = 0;
    while answered < sent {
        match answer(fd, &mut out) {
            Ok(n) => check(n == asked(answered) as usize, "the answers in order"),
            Err(e) => {
                check(e == 5, "EIO");
                break;
            }
        }
        answered += 1;
    }
    let failed = sent - answered;
    for _ in 1..failed {
        check(
            answer(fd, &mut out) == Err(5),
            "the turns after a failed one",
        );
    }
    check(turn(fd, 9, &[], &mut out) == Ok(9), "one more turn");
    print(b"answered ");
    print_number(answered);
    print(b" failed ");
    print_number(failed);
    print(b"\n");
}

fn stuck(label: &[u8]) {
    let fd = open(label);
    check(fd >= 0, "open a session");
    print(b"open\n");
    let turn = 1u32.to_le_bytes();
    let args = [fd as usize, turn.as_ptr() as usize, 4, 0, 0, 0];
    let refused = loop {
        let n = syscall(nr::WRITE, args);
        if n != 4 {
            break -n;
        }
    };
    print(b"refused ");
    print_number(refused as usize);
    print(b"\n");
}

/// A dotted IPv4 address.
fn ipv4(text: &[u8]) -> [u8; 4] {
    let mut out = [0u8; 4];
    let mut parts = text.split(|&b| b == b'.');
    for o in &mut out {
        *o = parts.next().map_or(0, number) as u8;
    }
    out
}

fn main() -> i32 {
    let label = arg(2).unwrap_or(b"chat");
    match arg(1) {
        Some(b"chat") => chat(label),
        Some(b"fork") => fork(label),
        Some(b"resume") => context(label, 1, Wait::Line, Before::Nothing),
        Some(b"queue") => context(label, 1, Wait::Line, Before::Sent),
        Some(b"retry") => context(label, 1, Wait::Line, Before::Retried),
        Some(b"again") => context(label, 1, Wait::Line, Before::Again),
        Some(b"bytes") => bytes(label),
        Some(b"refused") => context(label, 1, Wait::Line, Before::Refused),
        Some(b"await") => context(label, 1, Wait::Go, Before::Nothing),
        Some(b"append") => last(label, 0),
        Some(b"over") => last(label, OVER),
        Some(b"most") => most(label),
        Some(b"opened") => opened(label),
        Some(b"long") => context(label, 2, Wait::Line, Before::Nothing),
        Some(b"huge") => context(label, 65, Wait::Line, Before::Nothing),
        Some(b"parts") => context(label, 9, Wait::Line, Before::Again),
        Some(b"beat") => beat(label, 1),
        Some(b"beats") => beat(label, TURN_MAX),
        Some(b"hosted") => hosted(label),
        Some(b"bench") => bench(label),
        Some(b"whole") => whole(label),
        Some(b"flood") => flood(label),
        Some(b"stuck") => stuck(label),
        Some(b"none") => none(
            label,
            arg(3).map_or(0, number) as u16,
            ipv4(arg(4).unwrap_or(b"0.0.0.0")),
        ),
        _ => check(false, "mode"),
    }
    0
}

rhizo_cells::entry!(main);
