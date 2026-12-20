//! A cell's kernel endpoint (task 4.2 of `add-cell-hierarchy`, design
//! D10): requests sent on `/run/rhizo/kernel` in the control protocol's
//! frames (`rhizo_control::cell`, written here by hand, as a program in
//! any language would), each result printed as an error number (0 for
//! none).
//!
//! - `basics`: prints `kernel E` for opening the endpoint; `garbage E`
//!   for a message that is no request; `channel E N` for a new channel
//!   (`N` ends received) and `pair M` of a message sent through it;
//!   `derive E N` for an end derived with the send right only, `derived
//!   read E` and `derived write E` through it; `revoke E` for revoking
//!   what was derived from the end, then `revoked write E`, and `kept
//!   write E` through the end itself; `widen E` for deriving a right the
//!   end lacks, `unsent E` for naming a handle the message does not carry
//!   and `unnamed E` for a cell handle the cell does not hold;
//! - `denied`: prints `channel E` for a channel asked without the right,
//!   and `spawn E` for a child asked without the right;
//! - `spawn`: forks itself into a child (16 MiB, egress `none`) passing
//!   one end of a channel as `gift` and asking for a channel `up`, and
//!   prints `fork E P` (`P` the child's number); the child, whose wait for
//!   the reply ends at once, prints `child P` (its own number), `child
//!   kernel E` for its kernel endpoint (it has none), `old write E` for the
//!   end it inherited but was not given, then writes on `gift` and `up`,
//!   which the parent prints as `gift M` and `up M`, and waits on `up`;
//!   `control E` for deriving from the control handle the parent got,
//!   after which the parent lets the child end; `program E P` for
//!   `/hello` in its files; `again E` for a label it used, `wider E` for
//!   egress wider than its own, `missing E` for a program not in its
//!   files and `template E` for a copy of a template; then it sleeps until
//!   it is ended.
//!
//! Never run on Linux.
#![no_std]
#![no_main]

use rhizo_cells::{arg, check, nr, print, syscall};

#[cfg(target_arch = "aarch64")]
mod more {
    pub const RECVFROM: usize = 207;
    pub const SENDMSG: usize = 211;
    pub const RECVMSG: usize = 212;
}
#[cfg(target_arch = "x86_64")]
mod more {
    pub const RECVFROM: usize = 45;
    pub const SENDMSG: usize = 46;
    pub const RECVMSG: usize = 47;
}
use more::*;

const AT_FDCWD: usize = -100isize as usize;
const O_RDWR: usize = 2;
const MSG_DONTWAIT: usize = 0x40;
/// Rights of a channel's end (`rhizo_control::rights`).
const SEND: u16 = 1 << 4;
const RECEIVE: u16 = 1 << 5;
const CARRY: u16 = 1 << 6;
/// Request kinds (`rhizo_control::cell`).
const CHANNEL: u8 = 0x21;
const DERIVE: u8 = 0x22;
const REVOKE: u8 = 0x23;
const SPAWN: u8 = 0x20;

/// Prints `what`, `n` in decimal and a newline.
fn line(what: &[u8], n: isize) {
    print(what);
    print(b" ");
    let mut digits = [0u8; 21];
    let mut at = digits.len();
    let mut v = n.unsigned_abs();
    loop {
        at -= 1;
        digits[at] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if n < 0 {
        at -= 1;
        digits[at] = b'-';
    }
    print(&digits[at..]);
    print(b"\n");
}

/// What a call returned, as printed: the error, or 0.
fn err(r: isize) -> isize {
    if r < 0 { -r } else { 0 }
}

fn write(fd: usize, bytes: &[u8]) -> isize {
    syscall(
        nr::WRITE,
        [fd, bytes.as_ptr() as usize, bytes.len(), 0, 0, 0],
    )
}

/// A read of `fd` into `buf` that does not wait.
fn read_now(fd: usize, buf: &mut [u8]) -> isize {
    syscall(
        RECVFROM,
        [fd, buf.as_mut_ptr() as usize, buf.len(), MSG_DONTWAIT, 0, 0],
    )
}

/// Sends `bytes` on `fd` with the descriptors `fds` as `SCM_RIGHTS`.
fn send_fds(fd: usize, bytes: &[u8], fds: &[u32]) -> isize {
    let iov = [bytes.as_ptr() as usize, bytes.len()];
    let mut control = [0u8; 16 + 4 * 4];
    let len = 16 + 4 * fds.len();
    control[..8].copy_from_slice(&(len as u64).to_le_bytes());
    control[8..12].copy_from_slice(&1u32.to_le_bytes()); // SOL_SOCKET
    control[12..16].copy_from_slice(&1u32.to_le_bytes()); // SCM_RIGHTS
    for (i, f) in fds.iter().enumerate() {
        control[16 + 4 * i..20 + 4 * i].copy_from_slice(&f.to_le_bytes());
    }
    let msg: [usize; 7] = [
        0,
        0,
        iov.as_ptr() as usize,
        1,
        control.as_ptr() as usize,
        if fds.is_empty() { 0 } else { len },
        0,
    ];
    syscall(SENDMSG, [fd, msg.as_ptr() as usize, 0, 0, 0, 0])
}

/// One message on `fd` into `buf`, with room for four handles: its
/// length or the error, and the descriptors it brought.
fn recv_fds(fd: usize, buf: &mut [u8]) -> (isize, [u32; 4], usize) {
    let iov = [buf.as_mut_ptr() as usize, buf.len()];
    let mut control = [0u8; 16 + 4 * 4];
    let mut msg: [usize; 7] = [
        0,
        0,
        iov.as_ptr() as usize,
        1,
        control.as_mut_ptr() as usize,
        control.len(),
        0,
    ];
    let n = syscall(RECVMSG, [fd, msg.as_mut_ptr() as usize, 0, 0, 0, 0]);
    let mut fds = [0u32; 4];
    let len = u64::from_le_bytes(control[..8].try_into().unwrap_or_default()) as usize;
    let mut k = 0;
    if n >= 0 && msg[5] >= 16 && len >= 16 {
        k = ((len - 16) / 4).min(4);
        for (i, f) in fds.iter_mut().enumerate().take(k) {
            *f = u32::from_le_bytes(
                control[16 + 4 * i..20 + 4 * i]
                    .try_into()
                    .unwrap_or_default(),
            );
        }
    }
    (n, fds, k)
}

/// Reads the kernel's reply on `k`: the error number it gives (0 for
/// `done`), and the descriptors it brought.
fn reply(k: usize) -> (isize, [u32; 4], usize) {
    let (n, buf, fds, got) = reply_frame(k);
    check(n >= 12 && buf[..3] == [1, b'Z', 4], "a reply frame");
    (errno_of(&buf), fds, got)
}

/// One message on `k`, as received, for a reply.
fn reply_frame(k: usize) -> (isize, [u8; 64], [u32; 4], usize) {
    let mut buf = [0u8; 64];
    let (n, fds, got) = recv_fds(k, &mut buf);
    (n, buf, fds, got)
}

/// The error number of reply frame `buf`, 0 for `done`.
fn errno_of(buf: &[u8]) -> isize {
    match buf[3] {
        0x81 => 0,
        0x82 => u16::from_le_bytes([buf[12], buf[13]]) as isize,
        _ => -1,
    }
}

/// The value of `done` reply frame `buf`.
fn value_of(buf: &[u8]) -> isize {
    u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) as isize
}

/// Sends request `kind` with `payload` and the descriptors `fds` on `k`,
/// then reads its reply.
fn ask(k: usize, kind: u8, payload: &[u8], fds: &[u32]) -> (isize, [u32; 4], usize) {
    send(k, kind, payload, fds);
    reply(k)
}

/// Sends request `kind` with `payload` and the descriptors `fds` on `k`.
fn send(k: usize, kind: u8, payload: &[u8], fds: &[u32]) {
    let mut frame = [0u8; 256];
    frame[..4].copy_from_slice(&[1, b'Z', 4, kind]);
    frame[4..8].copy_from_slice(&7u32.to_le_bytes());
    frame[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    frame[12..12 + payload.len()].copy_from_slice(payload);
    let sent = send_fds(k, &frame[..12 + payload.len()], fds);
    check(sent >= 0, "send a request");
}

/// A request's payload, written field by field as `rhizo_control` encodes
/// it.
struct Payload {
    bytes: [u8; 200],
    len: usize,
}

impl Payload {
    fn new() -> Self {
        Self {
            bytes: [0; 200],
            len: 0,
        }
    }
    fn raw(&mut self, b: &[u8]) -> &mut Self {
        self.bytes[self.len..self.len + b.len()].copy_from_slice(b);
        self.len += b.len();
        self
    }
    fn u8(&mut self, v: u8) -> &mut Self {
        self.raw(&[v])
    }
    fn u16(&mut self, v: u16) -> &mut Self {
        self.raw(&v.to_le_bytes())
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.raw(&v.to_le_bytes())
    }
    fn u64(&mut self, v: u64) -> &mut Self {
        self.raw(&v.to_le_bytes())
    }
    fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.u32(b.len() as u32).raw(b)
    }
    fn get(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// A `spawn` payload after its source: child `label` with 16 MiB, egress
/// `full` if `wide` (else `none`), no kernel endpoint, passing the handle
/// at position 0 as `gift` if `gift`, and asking for a channel `up` if
/// `up`.
fn child(p: &mut Payload, label: &[u8], wide: bool, gift: bool, up: bool) {
    p.bytes(label)
        .u64(16 << 20)
        .u64(u64::MAX)
        .u32(16)
        .u32(0)
        .u8(if wide { 2 } else { 0 })
        .u8(0) // ceiling: the egress policy
        .u8(0) // cascade
        .u8(0) // no kernel endpoint
        .u32(gift as u32);
    if gift {
        p.u8(0).u8(0).u16(SEND).bytes(b"gift");
    }
    match up {
        true => p.u8(1).u16(SEND | RECEIVE).bytes(b"up"),
        false => p.u8(0),
    };
}

/// A `spawn` of a copy of the requester, as [`child`] describes.
fn fork(label: &[u8], wide: bool, gift: bool, up: bool) -> Payload {
    let mut p = Payload::new();
    p.u8(0);
    child(&mut p, label, wide, gift, up);
    p
}

/// A `spawn` of the program at `path` in the requester's files.
fn program(path: &[u8], label: &[u8]) -> Payload {
    let mut p = Payload::new();
    p.u8(2).bytes(path).u32(1).bytes(path);
    child(&mut p, label, false, false, false);
    p
}

/// The payload naming the handle at `at` among the message's, with
/// `rights` and no label (`derive`).
fn derive(at: u8, rights: u16) -> [u8; 8] {
    let r = rights.to_le_bytes();
    [0, at, r[0], r[1], 0, 0, 0, 0]
}

fn open_kernel() -> usize {
    let path = b"/run/rhizo/kernel\0";
    let k = syscall(
        nr::OPENAT,
        [AT_FDCWD, path.as_ptr() as usize, O_RDWR, 0, 0, 0],
    );
    line(b"kernel", err(k));
    check(k >= 0, "open the kernel endpoint");
    k as usize
}

fn basics() -> i32 {
    let k = open_kernel();
    check(write(k, b"nonsense") == 8, "send garbage");
    line(b"garbage", reply(k).0);
    let (e, ends, n) = ask(k, CHANNEL, &(SEND | RECEIVE).to_le_bytes(), &[]);
    line(b"channel", e);
    check(n == 2, "two ends");
    line(b"channel ends", n as isize);
    let (a, b) = (ends[0] as usize, ends[1] as usize);
    check(write(a, b"ping") == 4, "write on the new channel");
    let mut buf = [0u8; 16];
    let got = read_now(b, &mut buf);
    check(got == 4, "read on the new channel");
    print(b"pair ");
    print(&buf[..4]);
    print(b"\n");
    let (e, given, n) = ask(k, DERIVE, &derive(0, SEND), &[a as u32]);
    line(b"derive", e);
    line(b"derive ends", n as isize);
    let d = given[0] as usize;
    line(b"derived read", err(read_now(d, &mut buf)));
    line(b"derived write", err(write(d, b"via d")));
    let (e, _, _) = ask(k, REVOKE, &[0, 0], &[a as u32]);
    line(b"revoke", e);
    line(b"revoked write", err(write(d, b"late")));
    line(b"kept write", err(write(a, b"still")));
    line(
        b"widen",
        ask(k, DERIVE, &derive(0, SEND | CARRY), &[a as u32]).0,
    );
    line(b"unsent", ask(k, DERIVE, &derive(3, SEND), &[a as u32]).0);
    let none = [1, 4, 0, 0, 0, b'n', b'o', b'n', b'e'];
    line(b"unnamed", ask(k, REVOKE, &none, &[]).0);
    0
}

fn denied() -> i32 {
    let k = open_kernel();
    let (e, _, _) = ask(k, CHANNEL, &SEND.to_le_bytes(), &[]);
    line(b"channel", e);
    line(
        b"spawn",
        ask(k, SPAWN, fork(b"kid", false, false, false).get(), &[]).0,
    );
    0
}

/// Reads one message on `fd` and prints it after `what`.
fn show(what: &[u8], fd: usize) {
    let mut buf = [0u8; 32];
    let n = syscall(
        nr::READ,
        [fd, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0],
    );
    check(n > 0, "a message");
    print(what);
    print(b" ");
    print(&buf[..n as usize]);
    print(b"\n");
}

fn spawn() -> i32 {
    let k = open_kernel();
    let (_, ends, _) = ask(k, CHANNEL, &(SEND | RECEIVE).to_le_bytes(), &[]);
    let (a, b) = (ends[0] as usize, ends[1] as usize);
    send(k, SPAWN, fork(b"kid", false, true, true).get(), &[a as u32]);
    let (n, buf, fds, _) = reply_frame(k);
    if n <= 0 {
        return forked(a);
    }
    if errno_of(&buf) != 0 {
        line(b"fork", errno_of(&buf));
        return 1;
    }
    line(b"fork 0", value_of(&buf));
    show(b"gift", b);
    let up = fds[0] as usize;
    show(b"up", up);
    // A handle on the child with the control right only, while it waits.
    let mut p = Payload::new();
    p.u8(1).bytes(b"kid").u16(1 << 3).bytes(b"kid2");
    line(b"control", ask(k, DERIVE, p.get(), &[]).0);
    check(write(up, b"bye") == 3, "let the child go");
    send(k, SPAWN, program(b"/hello", b"hello").get(), &[]);
    let (_, buf, _, _) = reply_frame(k);
    match errno_of(&buf) {
        0 => line(b"program 0", value_of(&buf)),
        e => line(b"program", e),
    }
    let again = fork(b"kid", false, false, false);
    line(b"again", ask(k, SPAWN, again.get(), &[]).0);
    let wider = fork(b"wide", true, false, false);
    line(b"wider", ask(k, SPAWN, wider.get(), &[]).0);
    let missing = program(b"/none", b"none");
    line(b"missing", ask(k, SPAWN, missing.get(), &[]).0);
    let mut template = Payload::new();
    template.u8(1).bytes(b"kid");
    child(&mut template, b"copy", false, false, false);
    line(b"template", ask(k, SPAWN, template.get(), &[]).0);
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

/// The child of `spawn`, holding the copy of end `a` it was not given.
fn forked(a: usize) -> i32 {
    line(b"child", syscall(nr::GETPID, [0; 6]));
    let path = b"/run/rhizo/kernel\0";
    let k = syscall(
        nr::OPENAT,
        [AT_FDCWD, path.as_ptr() as usize, O_RDWR, 0, 0, 0],
    );
    line(b"child kernel", err(k));
    line(b"old write", err(write(a, b"old")));
    let mut up = 0;
    for (path, what) in [
        (&b"/run/rhizo/chan/gift\0"[..], &b"gift"[..]),
        (b"/run/rhizo/chan/up\0", b"hi"),
    ] {
        let fd = syscall(
            nr::OPENAT,
            [AT_FDCWD, path.as_ptr() as usize, O_RDWR, 0, 0, 0],
        );
        check(fd >= 0, "open a handle given");
        check(
            write(fd as usize, what) == what.len() as isize,
            "write on it",
        );
        up = fd as usize;
    }
    // Alive until the parent used its control handle.
    let mut buf = [0u8; 8];
    let n = syscall(
        nr::READ,
        [up, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0],
    );
    check(n == 3, "the parent's word");
    0
}

fn main() -> i32 {
    match arg(1) {
        Some(b"basics") => basics(),
        Some(b"denied") => denied(),
        Some(b"spawn") => spawn(),
        _ => 2,
    }
}

rhizo_cells::entry!(main);
