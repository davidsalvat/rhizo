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
//! - `flood`: asks for channels without end and reads no answer;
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
//!   files; `no memory E`, `no cpu E` and `no sockets E` for children asked
//!   for with none of each, the last with a channel; `template E P` twice for copies `copy` (8 MiB, room for one
//!   descendant) and `copy2` (2 MiB) of the template its handle `cell/tpl` controls, `no template E` for a copy
//!   of a live child; `narrow E` for narrowing `copy`'s egress to `none`
//!   and `narrow wider E` for widening it to `full`; `reparent E` for
//!   moving `copy2` under `copy`, `back E` for moving it back under
//!   itself, `promote E` for making it a root and `gone E` for moving it
//!   back again; then it sleeps until it is ended.
//! - `full` (change `refuse-shares-without-memory`): makes `copy` and
//!   `copy2` of the template `cell/tpl` controls, takes memory until
//!   refused, prints `full` and sleeps until the host wakes it; then
//!   prints `reparent E` for moving `copy2` under `copy`, `promote E` for
//!   making it a root and `asked`, and does so again each time it is woken;
//! - `bomb` (task 4.3): forks itself, each copy with the spawn right,
//!   twelve times at sizes from 16 MiB with room for three descendants
//!   down to 2 MiB with none, and every child it gets does the same; each
//!   cell prints `done` and sleeps until it is ended;
//! - `escape` (task 4.3), holding `cell/self` and `cell/parent` without
//!   the control right: prints `narrow self E` for widening its own
//!   egress, `promote self E`, `reparent self E` for moving itself under
//!   its parent, `reparent parent E` for moving its parent under itself,
//!   `control self E` for deriving a control handle on itself, and
//!   `wider child E` for a child with egress `full`;
//! - `copies ALL SOME` (change `finite-default-limits`): takes ALL MiB and,
//!   once it has the file `/go`, writes SOME of them again, asking for a
//!   fork of itself before each;
//! - `kinds` (task 4.3): makes a child of each kind, printing `fork E P`
//!   (the fork prints `forked` and exits), `program E P` for `/hello` and
//!   `template E P` for a copy of the template `cell/tpl` controls, then
//!   sleeps until it is ended.
//! - `many MIB` (change `count-inherited-memory`): asks for copies of MIB MiB
//!   of the template its handle `cell/tpl` controls until it is refused,
//!   prints `made N` and sleeps until it is ended.
//! - `inherits ALL MIB TIMES` (change `count-inherited-memory`): once it has
//!   the file `/go`, takes ALL MiB, asks for a fork of itself with a limit of
//!   MIB, printing `fork E`, and unmaps them, TIMES times or until refused;
//!   then prints `done`. The fork takes memory until refused, prints `held`
//!   and keeps it. Both sleep until they are ended.
//! - `stale`: prints `template E` for a copy of the template its handle
//!   `cell/tpl` controlled until it was revoked.
//! - `modules` (task 1.2 of `add-cell-modules`): adds module `python` as
//!   `py`, printing `add 0 P`, sends `ping` on `chan/py` and prints `py M`
//!   of the echo; then is refused `again E` for the label `py` once more,
//!   `unlisted E` for a module its policy does not name, `missing E` for
//!   one it names that is not loaded, `old E` for `python` at version `2`,
//!   `capped E` for `big`, which needs more than its entry's cap, and
//!   `wide E` for `net`, which asks for egress the cell lacks; adds
//!   `python` again as `py2` (`second 0 P`) and is refused a third
//!   (`third E`); prints `done` and sleeps until the host wakes it, then
//!   prints `dropped E` for `python` once more, and sleeps until it is
//!   ended.
//! - `approver` (task 1.3 of `add-cell-modules`): sleeps until the host
//!   wakes it, then asks for the approval requests of its children, printing `approvals E`, and again
//!   (`again E`); then for each of three requests it reads on
//!   `/run/rhizo/approvals` prints `asked M V L C` (the module, version,
//!   label and requester), approves the first (`yes E`), denies the second
//!   (`no E`) and answers a request it never got (`unknown E`), and leaves
//!   the third unanswered; prints `done` and sleeps until it is ended.
//! - `asks` (task 1.3): adds `python` as `a` (`first 0 P`) and `b`
//!   (`second E`), then sends two adds at once, `c` and `d`, printing the
//!   answers as they come (`busy E`, then `third E`); prints `done` and
//!   sleeps until it is ended.
//! - `once` (task 1.3): adds `python` as `a` (`first E`), prints `done`
//!   and sleeps until it is ended.
//! - `root` (task 1.3): adds `net` as `n` (`net 0 P`), then `net` as `m`,
//!   printing `again E` once answered, and sleeps until it is ended.
//! - `programs [small]` (change `count-kept-file-pages`): with `small`,
//!   prints `small E` for `/usr/bin/hello wait` of its files in a child with
//!   4, 64 and 128 KiB; starts it in eight children with 4 MiB each,
//!   printing `program E` for each, and sleeps until it is ended.
//! - `twice [LABEL]` (change `show-whole-approvals`): adds `net` as `n`
//!   (`first E`), sleeps until the host wakes it, adds the same once more, as
//!   `LABEL` if given (`again 0 P`), prints `done` and sleeps until it is ended.
//! - `files` (task 1.5 of `add-cell-modules`): adds the file-only module
//!   `words` (`add 0 0`), prints `read M` of its `hello.txt` under
//!   `/opt/modules/words`, `write E` for opening it to write and `create
//!   E` for a new file there; is refused `again E` for `words` once more
//!   and `nochild E` for `pylib`, whose files are for a `python` child it
//!   does not have yet; adds `python` as `py` (`py 0 P`), then `pylib`
//!   (`pylib 0 0`), and prints `mine E` for `pylib`'s file in its own
//!   files; prints `done` and sleeps until it is ended.
//! - `siblings` (task 1.3a of `add-cell-modules`): adds module `req` as
//!   `req` (`req 0 P`), prints `asked M` of the message it reads on
//!   `chan/req`, adds `docs` as `docs` (`docs 0 P`), sends `here` on
//!   `chan/req` carrying a descriptor of its endpoint `chan/docs`
//!   (`passed E`), prints `done` and sleeps until it is ended.
//! - `requester` (task 1.3a), a module child: is refused `own E` for an
//!   add of `python` under its empty policy, sends `need docs` on
//!   `chan/parent`, prints `got K` for the descriptors of the answer,
//!   sends `ping` on the first and prints `docs M` of the echo, then
//!   `handle E` for opening `/run/rhizo/cell/docs` (it holds none);
//!   prints `done` and sleeps until it is ended.
//! - `delegator` (task 1.3a): adds `coder` as `coder` delegating it a
//!   policy, refused `lacks E` for an entry for `requests` its own policy
//!   lacks, `slice E` for a 32 MiB slice and `granted E` for `python` with
//!   its egress granted; then adds it with `python` 3, `numpy` and `net`,
//!   two children, 8 MiB and four sockets (`coder 0 P`), prints `done` and
//!   sleeps until it is ended.
//! - `coder` (task 1.3a), a module child holding a delegated policy: adds
//!   `python` (`python 0 P`) and `numpy` (`numpy 0 P`), is refused `third
//!   E` for a third module past its slice and `net E` for `net`, whose
//!   egress it lacks; prints `done` and sleeps until it is ended.
//! - `overseer` (change `operator-approves-delegated-adds`): asks for its
//!   children's approval requests (`approvals 0`), adds `coder` as `coder`
//!   delegating it `python` 3 marked `ask`, which its parent approves
//!   (`coder 0 P`), and sleeps until the host wakes it; then approves the
//!   first request there was (`yes E`), prints `done` and sleeps until it
//!   is ended.
//! - `requests` (task 1.7 of `add-cell-modules`): adds `requests` as `rq`
//!   (`requests 0 P` once approved), prints `done` and sleeps until it is
//!   ended.
//! - `refusals` (task 1.7): is refused `unlisted E` for a module its
//!   policy does not name, `unsigned E` for one loaded unsigned, `wide E`
//!   for `net`, which asks for egress wider than its own, and `memory E`
//!   for `big`, past its budget's memory, and `no memory E`, `no cpu E` and
//!   `no sockets E` for `bare`, which has no least limits, asked for with
//!   none of each; adds `python` as `py` (`add 0
//!   P`) and is refused `children E` for a second, past its budget's
//!   children; prints `done` and sleeps until it is ended.
//! - `subset` (task 1.7): is refused `approver E` for an add of `mid`
//!   delegating a policy its parent approves, under its own the host
//!   approves; adds it delegating one child, `python` 3.13 capped at 4
//!   MiB and `sub` (`mid 0 P`), prints `done` and sleeps until it is
//!   ended.
//! - `mid` (task 1.7), a module child holding a delegated policy: adds
//!   `sub` delegating it an entry, refused `lacks E` for `ruby`, `looser
//!   E` for `python` 3, `cap E` for `python` 3.13 uncapped, `granted E`
//!   with its egress granted and `unsigned E` allowing unsigned modules;
//!   then adds it with `python` 3.13.1 capped at 2 MiB, marked `ask`
//!   (`sub 0 P`); prints `done` and sleeps until it is ended.
//! - `fuzz` (task 1.7): sends 3000 frames on its kernel endpoint, each a
//!   request (`add`, with and without a delegated policy, `answer`,
//!   `approvals`, `spawn`) changed by a fixed-seed generator (bytes,
//!   kind, length, lengths inside), some carrying the endpoint itself,
//!   and checks one reply comes to each, with its identifier and `done`
//!   or an error number, but to those carrying the endpoint, refused
//!   with `EPERM`; prints `answered N`, `made M` (the replies `done`),
//!   `unmoved U` (the frames refused) and `done`, sleeps until the host wakes it, then adds
//!   `python` as `last` (`after 0 P`) and sleeps until it is ended.
//! - `full-lockfile`: sends one of 16 KiB, the longest, prints `full E` and
//!   sleeps until it is ended.
//! - `lockfile` (task 3.2b of `add-cell-modules`): is refused `big E`
//!   for a lockfile past 16 KiB and `empty E` for an empty one; sends two
//!   requests at once with a lockfile, printing `request 0 N` (`N` the
//!   first's number) and `again E` for the second, refused while the
//!   first is kept; prints `done`, then asks again every 50 ms until the
//!   host has taken the first (`after 0 M`), and sleeps until it is ended.
//! - `child` (task 4.4, `cell.child_spawn_us`): sleeps until the host
//!   wakes it, then forks a child of 8 MiB, which exits at once; again
//!   each time it is woken. Refused, it fails, or with `goes-on` prints
//!   `refused E` and goes on; with `lets-go` it drops its handle on each
//!   child (`cell/<label>`) at once.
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
    pub const UNLINKAT: usize = 35;
}
#[cfg(target_arch = "x86_64")]
mod more {
    pub const RECVFROM: usize = 45;
    pub const SENDMSG: usize = 46;
    pub const RECVMSG: usize = 47;
    pub const UNLINKAT: usize = 263;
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
const NARROW: u8 = 0x24;
const REPARENT: u8 = 0x25;
const PROMOTE: u8 = 0x26;
const ADD: u8 = 0x27;
const APPROVALS: u8 = 0x28;
/// The control protocol's version, in every frame (`rhizo_control::VERSION`).
const VERSION: u8 = 19;
const ANSWER: u8 = 0x29;
const LOCKFILE: u8 = 0x2a;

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
    check(n >= 12 && buf[..3] == [1, b'Z', VERSION], "a reply frame");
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
    check(try_send(k, kind, payload, fds), "send a request");
}

/// [`send`], or `false` when the endpoint takes nothing.
fn try_send(k: usize, kind: u8, payload: &[u8], fds: &[u32]) -> bool {
    let mut frame = [0u8; 256];
    frame[..4].copy_from_slice(&[1, b'Z', VERSION, kind]);
    frame[4..8].copy_from_slice(&7u32.to_le_bytes());
    frame[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    frame[12..12 + payload.len()].copy_from_slice(payload);
    send_fds(k, &frame[..12 + payload.len()], fds) >= 0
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
    /// With the `len` bytes at `at` zero.
    fn without(mut self, at: usize, len: usize) -> Self {
        self.bytes[at..at + len].fill(0);
        self
    }
}

/// A `spawn` payload after its source: child `label` with `mib` MiB and
/// as many sockets, `cells` descendants, egress `full` if `wide` (else `none`), no kernel endpoint, passing the
/// handle at position 0 as `gift` if `gift`, and asking for a channel `up`
/// if `up`.
fn child(p: &mut Payload, label: &[u8], mib: u64, cells: u32, wide: bool, gift: bool, up: bool) {
    p.bytes(label)
        .u64(mib << 20)
        .u64(u64::MAX)
        .u32(mib as u32)
        .u32(cells)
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
    child(&mut p, label, 16, 0, wide, gift, up);
    p
}

/// A `spawn` of the program at `path` in the requester's files.
fn program(path: &[u8], label: &[u8]) -> Payload {
    let mut p = Payload::new();
    p.u8(2).bytes(path).u32(1).bytes(path);
    child(&mut p, label, 16, 0, false, false, false);
    p
}

/// A `spawn` of a copy of the template the handle `cell/tpl` controls,
/// as `label`, with `mib` MiB and `cells` descendants.
fn template(label: &[u8], mib: u64, cells: u32) -> Payload {
    let mut p = Payload::new();
    p.u8(1).bytes(b"tpl");
    child(&mut p, label, mib, cells, false, false, false);
    p
}

/// Asks on `k` for request `kind` with `payload`, and prints `what` and
/// the error, or `what 0 N` for `done` with value `N`.
fn done(k: usize, what: &[u8], kind: u8, payload: &[u8]) {
    send(k, kind, payload, &[]);
    let (_, buf, _, _) = reply_frame(k);
    match errno_of(&buf) {
        0 => {
            print(what);
            line(b" 0", value_of(&buf));
        }
        e => line(what, e),
    }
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

fn flood() -> i32 {
    const O_NONBLOCK: usize = 0o4000;
    let path = c"/run/rhizo/kernel".as_ptr() as usize;
    let k = syscall(nr::OPENAT, [AT_FDCWD, path, O_RDWR | O_NONBLOCK, 0, 0, 0]);
    check(k >= 0, "open the kernel endpoint");
    // A channel it never takes: more work to answer than to ask for.
    let mut frame = [0u8; 14];
    frame[..4].copy_from_slice(&[1, b'Z', VERSION, CHANNEL]);
    frame[8] = 2;
    frame[12..].copy_from_slice(&SEND.to_le_bytes());
    loop {
        send_fds(k as usize, &frame, &[]);
    }
}

/// Mode `work KIND`: the same work over and over once it is woken.
fn work() -> i32 {
    let kind = arg(2).expect("a kind");
    let k = if kind == b"pours" { 0 } else { kernel_now() };
    if kind == b"tells" {
        send(k, SPAWN, fork(b"kid", false, false, false).get(), &[]);
        if reply_frame(k).0 <= 0 {
            loop {
                rhizo_cells::sleep_ns(3_600_000_000_000);
            }
        }
    }
    let sock = if kind == b"pours" {
        let number = |a: Option<&[u8]>| {
            let digits = a.expect("a number").iter();
            digits.fold(0u32, |n, d| n * 10 + u32::from(d - b'0'))
        };
        let (ip, port) = (number(arg(3)), number(arg(4)));
        let mut to = [0u8; 16];
        to[0] = 2;
        to[2..4].copy_from_slice(&(port as u16).to_be_bytes());
        to[4..8].copy_from_slice(&ip.to_be_bytes());
        let s = syscall(nr::SOCKET, [2, 1, 0, 0, 0, 0]);
        check(s >= 0, "a socket");
        let c = syscall(nr::CONNECT, [s as usize, to.as_ptr() as usize, 16, 0, 0, 0]);
        check(c == 0, "connect");
        s as usize
    } else {
        0
    };
    rhizo_cells::sleep_ns(3_600_000_000_000);
    let mut buf = [7u8; 4096];
    for i in 0u32.. {
        match kind {
            b"spins" => core::hint::spin_loop(),
            b"asks" => {
                let _ = ask(k, SPAWN, &[], &[]);
            }
            b"tells" => {
                #[cfg(target_arch = "x86_64")]
                const KILL: usize = 62;
                #[cfg(target_arch = "aarch64")]
                const KILL: usize = 129;
                check(syscall(KILL, [2, 28, 0, 0, 0, 0]) == 0, "tell it");
            }
            b"kids" => {
                let label = [b'a' + (i % 20) as u8];
                let mut p = Payload::new();
                p.u8(0);
                child(&mut p, &label, 1, 0, false, false, false);
                send(k, SPAWN, p.get(), &[]);
                if reply_frame(k).0 <= 0 {
                    return 0;
                }
                let mut path = *b"/run/rhizo/cell/a\0";
                path[16] = label[0];
                syscall(UNLINKAT, [AT_FDCWD, path.as_ptr() as usize, 0, 0, 0, 0]);
            }
            _ => {
                const DONTWAIT: usize = 0x40;
                syscall(
                    nr::SENDTO,
                    [sock, buf.as_ptr() as usize, buf.len(), DONTWAIT, 0, 0],
                );
                read_now(sock, &mut buf);
            }
        }
    }
    0
}

/// Mode `goes`: asks for a channel and ends once the answer is there.
fn goes() -> i32 {
    let k = open_kernel();
    send(k, CHANNEL, &SEND.to_le_bytes(), &[]);
    while read_now(k, &mut [0; 256]) < 0 {}
    0
}

/// Mode `each-wake`: each time it is woken, asks for a channel and prints
/// `answered` once it has it.
fn each_wake() -> i32 {
    let k = kernel_now();
    loop {
        rhizo_cells::sleep_ns(3_600_000_000_000);
        let (e, ..) = ask(k, CHANNEL, &SEND.to_le_bytes(), &[]);
        line(b"answered", e);
    }
}

/// Mode `tells`: each time it is woken, sends a word on its channel `peer`
/// and asks for a channel at once.
fn tells() -> i32 {
    let k = kernel_now();
    let peer = open_rhizo(b"/run/rhizo/chan/peer\0") as usize;
    loop {
        rhizo_cells::sleep_ns(3_600_000_000_000);
        check(write(peer, b"word") == 4, "send a word");
        check(
            ask(k, CHANNEL, &SEND.to_le_bytes(), &[]).0 == 0,
            "a channel",
        );
    }
}

/// Mode `told`: prints `told` for each word that comes on its channel `peer`.
fn told() -> i32 {
    let peer = open_rhizo(b"/run/rhizo/chan/peer\0") as usize;
    let mut word = [0u8; 4];
    while syscall(nr::READ, [peer, word.as_mut_ptr() as usize, 4, 0, 0, 0]) == 4 {
        print(b"told\n");
    }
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
    done(k, b"program", SPAWN, program(b"/hello", b"hello").get());
    let again = fork(b"kid", false, false, false);
    line(b"again", ask(k, SPAWN, again.get(), &[]).0);
    let wider = fork(b"wide", true, false, false);
    line(b"wider", ask(k, SPAWN, wider.get(), &[]).0);
    let missing = program(b"/none", b"none");
    line(b"missing", ask(k, SPAWN, missing.get(), &[]).0);
    // After the source and the label.
    for (what, at, len) in lacking(1 + 4 + 4) {
        let poor = fork(b"poor", false, false, true).without(at, len);
        line(what, ask(k, SPAWN, poor.get(), &[]).0);
    }
    done(k, b"template", SPAWN, template(b"copy", 8, 1).get());
    done(k, b"template", SPAWN, template(b"copy2", 2, 0).get());
    // A live child is no template.
    let mut live = Payload::new();
    live.u8(1).bytes(b"copy");
    child(&mut live, b"copy3", 2, 0, false, false, false);
    line(b"no template", ask(k, SPAWN, live.get(), &[]).0);
    // Egress `none`, then `full`, wider than its own.
    line(
        b"narrow",
        ask(k, NARROW, &[4, 0, 0, 0, b'c', b'o', b'p', b'y', 0, 0], &[]).0,
    );
    line(
        b"narrow wider",
        ask(k, NARROW, &[4, 0, 0, 0, b'c', b'o', b'p', b'y', 2, 0], &[]).0,
    );
    let mut under = Payload::new();
    under.bytes(b"copy2").u8(1).bytes(b"copy");
    line(b"reparent", ask(k, REPARENT, under.get(), &[]).0);
    let mut back = Payload::new();
    back.bytes(b"copy2").u8(0);
    line(b"back", ask(k, REPARENT, back.get(), &[]).0);
    let mut copy2 = Payload::new();
    copy2.bytes(b"copy2");
    line(b"promote", ask(k, PROMOTE, copy2.get(), &[]).0);
    line(b"gone", ask(k, REPARENT, back.get(), &[]).0);
    loop {
        rhizo_cells::sleep_ns(3_600_000_000_000);
    }
}

/// Takes all the memory the cell may.
fn fill() {
    loop {
        let page = syscall(nr::MMAP, [0, 4096, 3, 0x22, usize::MAX, 0]);
        if page < 0 {
            break;
        }
        // SAFETY: the kernel just mapped this page for this cell.
        unsafe { (page as *mut u8).write_volatile(1) };
    }
    print(b"full\n");
}

/// Children that each run one program of its files.
fn programs() -> i32 {
    let k = kernel_now();
    let program = |label: &[u8], limit: u64| {
        let path = b"/usr/bin/hello";
        let mut p = Payload::new();
        p.u8(2).bytes(path).u32(2).bytes(path).bytes(b"wait");
        let at = p.len + 4 + label.len();
        child(&mut p, label, 4, 0, false, false, false);
        p.bytes[at..at + 8].copy_from_slice(&limit.to_le_bytes());
        ask(k, SPAWN, p.get(), &[]).0
    };
    if rhizo_cells::arg(2).is_some() {
        for kib in [4, 64, 128] {
            line(b"small", program(b"small", kib << 10));
        }
    }
    for n in b'1'..=b'8' {
        line(b"program", program(&[b'p', n], 4 << 20));
    }
    loop {
        rhizo_cells::sleep_ns(3_600_000_000_000);
    }
}

/// Asks for child `label` with `mib` MiB and as many sockets that runs this
/// program, `/asker`, in `role`, and prints the error.
fn asker_in(k: usize, role: &[u8], label: &[u8], mib: u64) {
    let mut p = Payload::new();
    p.u8(2).bytes(b"/asker").u32(2).bytes(b"asker").bytes(role);
    child(&mut p, label, mib, 0, false, false, false);
    line(b"program", ask(k, SPAWN, p.get(), &[]).0);
}

fn write_data() {
    static DATA: [u8; 4096] = [7; 4096];
    let path = c"/data".as_ptr() as usize;
    let fd = syscall(nr::OPENAT, [AT_FDCWD, path, O_RDWR | 0x40, 0o600, 0, 0]);
    check(fd >= 0, "make a file");
    for _ in 0..512 {
        let wrote = write(fd as usize, &DATA);
        check(wrote == DATA.len() as isize, "room for it");
    }
    syscall(nr::CLOSE, [fd as usize, 0, 0, 0, 0, 0]);
}

fn unlink_data() -> isize {
    let path = c"/data".as_ptr() as usize;
    syscall(UNLINKAT, [AT_FDCWD, path, 0, 0, 0, 0])
}

/// As often as its second argument says: writes 2 MiB to `/data`, asks for a
/// child with the MiB its first says, in the role its third names, and
/// deletes the file, unless a fourth has it kept.
fn rounds() -> i32 {
    let number = |n: usize| arg(n).map_or(0, rhizo_cells::number);
    let k = kernel_now();
    for n in 0..number(3) as u8 {
        write_data();
        asker_in(
            k,
            arg(4).unwrap_or(b"stays"),
            &[b'p', b'0' + n],
            number(2) as u64,
        );
        if arg(5).is_none() {
            check(unlink_data() == 0, "delete it");
        }
    }
    print(b"rounds over\n");
    stays()
}

fn stays() -> ! {
    loop {
        rhizo_cells::sleep_ns(3_600_000_000_000);
    }
}

/// Deletes `/data` once the host gave it a file `/go`.
fn drops() -> ! {
    let go = [AT_FDCWD, c"/go".as_ptr() as usize, 0, 0, 0, 0];
    while syscall(nr::OPENAT, go) < 0 {
        rhizo_cells::sleep_ns(1_000_000);
    }
    check(unlink_data() == 0, "delete it");
    print(b"dropped\n");
    stays()
}

/// Writes 2 MiB to `/data`, then asks for a child that runs this program each
/// time it is woken: three times as it should be, three times each with more
/// descendants than it may have, with rights it does not hold on a channel, and
/// with two things under one label, and then as it should be again.
fn late() -> ! {
    let k = kernel_now();
    let (_, ends, _) = ask(k, CHANNEL, &SEND.to_le_bytes(), &[]);
    write_data();
    print(b"wrote\n");
    for n in 0.. {
        rhizo_cells::sleep_ns(3_600_000_000_000);
        let (cells, pass, up) = match n / 3 {
            1 => (99, None, false),
            2 => (0, Some(!0), false),
            3 => (0, Some(SEND), true),
            _ => (0, None, false),
        };
        let mut p = Payload::new();
        p.u8(2)
            .bytes(b"/asker")
            .u32(2)
            .bytes(b"asker")
            .bytes(b"stays");
        p.bytes(b"late")
            .u64(4 << 20)
            .u64(u64::MAX)
            .u32(4)
            .u32(cells);
        // As `child` has them, to the handles passed.
        p.u8(0).u8(0).u8(0).u8(0).u32(pass.is_some() as u32);
        if let Some(rights) = pass {
            p.u8(0).u8(0).u16(rights).bytes(b"one");
        }
        match up {
            true => p.u8(1).u16(SEND | RECEIVE).bytes(b"one"),
            false => p.u8(0),
        };
        let fds = &ends[..pass.is_some() as usize];
        line(b"program", ask(k, SPAWN, p.get(), fds).0);
    }
    stays()
}

/// Asks for two children of its own, once it has a kernel endpoint: one with
/// less memory than `/data` takes, and one with more.
fn parents() -> ! {
    let path = c"/run/rhizo/kernel".as_ptr() as usize;
    let k = loop {
        match syscall(nr::OPENAT, [AT_FDCWD, path, O_RDWR, 0, 0, 0]) {
            k if k >= 0 => break k as usize,
            _ => rhizo_cells::sleep_ns(1_000_000),
        }
    };
    asker_in(k, b"stays", b"small", 1);
    asker_in(k, b"stays", b"large", 3);
    print(b"parent\n");
    stays()
}

/// Full of memory, asks for a child each time it is woken.
fn retry() -> i32 {
    let k = kernel_now();
    fill();
    loop {
        rhizo_cells::sleep_ns(3_600_000_000_000);
        let mut p = Payload::new();
        p.u8(0);
        // As much as it holds, or the kernel refuses it before it makes one
        // (`count-inherited-memory`, design D4).
        child(&mut p, b"kid", 17, 0, false, false, false);
        line(b"spawn", ask(k, SPAWN, p.get(), &[]).0);
    }
}

/// Asks with nothing left of its memory limit, each time the host says so.
fn full() -> i32 {
    let k = open_kernel();
    done(k, b"template", SPAWN, template(b"copy", 8, 1).get());
    done(k, b"template", SPAWN, template(b"copy2", 2, 0).get());
    fill();
    let mut under = Payload::new();
    under.bytes(b"copy2").u8(1).bytes(b"copy");
    let mut copy2 = Payload::new();
    copy2.bytes(b"copy2");
    loop {
        rhizo_cells::sleep_ns(3_600_000_000_000);
        line(b"reparent", ask(k, REPARENT, under.get(), &[]).0);
        line(b"promote", ask(k, PROMOTE, copy2.get(), &[]).0);
        print(b"asked\n");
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

/// Opens `/run/rhizo/kernel` without printing.
fn kernel_now() -> usize {
    let path = b"/run/rhizo/kernel\0";
    let k = syscall(
        nr::OPENAT,
        [AT_FDCWD, path.as_ptr() as usize, O_RDWR, 0, 0, 0],
    );
    check(k >= 0, "open the kernel endpoint");
    k as usize
}

fn bomb() -> i32 {
    // Sizes in MiB, and descendants, tried in turn.
    const SIZES: [(u64, u32); 4] = [(16, 3), (8, 1), (4, 0), (2, 0)];
    let mut k = kernel_now();
    let mut tries = 0;
    while tries < 12 {
        let (mib, cells) = SIZES[tries % SIZES.len()];
        let mut p = Payload::new();
        p.u8(0)
            .bytes(&[b'b', b'a' + tries as u8])
            .u64(mib << 20)
            .u64(u64::MAX)
            .u32(mib as u32)
            .u32(cells)
            .u8(0) // egress `none`
            .u8(0) // ceiling: the egress policy
            .u8(0) // cascade
            .u8(1) // kernel endpoint: spawn
            .u32(0)
            .u8(0);
        send(k, SPAWN, p.get(), &[]);
        let (n, ..) = reply_frame(k);
        if n <= 0 {
            // The new child: it starts over on its own endpoint.
            k = kernel_now();
            tries = 0;
            continue;
        }
        tries += 1;
    }
    print(b"done\n");
    rhizo_cells::sleep_ns(3_600_000_000_000);
    line(
        b"dropped",
        ask(k, ADD, add(b"python", b"", b"py4").get(), &[]).0,
    );
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

/// Makes children that end at once or a little later, and asks for the
/// promotion of each: it lands before, while or after the child ends. If they
/// `stay`, each ends once it has been promoted.
fn promoter(stay: bool) -> i32 {
    let k = kernel_now();
    let mut promoted = 0;
    for round in 0..24u8 {
        let label = [b'p', b'0' + round / 10, b'0' + round % 10];
        let mut p = Payload::new();
        p.u8(0);
        child(&mut p, &label, 1, 0, false, false, false);
        send(k, SPAWN, p.get(), &[]);
        let (n, buf, _, _) = reply_frame(k);
        if n <= 0 {
            // A promoted cell is the first of a domain of its own.
            while stay && syscall(nr::GETPID, [0; 6]) != 1 {
                rhizo_cells::sleep_ns(100_000);
            }
            return if stay { 0 } else { spin_for(round) };
        }
        if errno_of(&buf) != 0 {
            line(b"FAIL a child", errno_of(&buf));
            return 1;
        }
        let mut p = Payload::new();
        p.bytes(&label);
        // Refused if it is gone by now, or while those promoted before it
        // hold too much of the CPU weight, which they give back as they end.
        let mut e = ask(k, PROMOTE, p.get(), &[]).0;
        let end = rhizo_cells::now_ns() + 15_000_000_000;
        while stay && e != 0 {
            if rhizo_cells::now_ns() > end {
                line(b"FAIL still not promoted: child", round as isize);
                line(b"refused with", e);
                return 1;
            }
            rhizo_cells::sleep_ns(100_000);
            e = ask(k, PROMOTE, p.get(), &[]).0;
        }
        promoted += isize::from(e == 0);
    }
    match stay {
        true => line(b"promoted", promoted),
        false => print(b"done\n"),
    }
    0
}

/// A child that ends after a time of its own.
fn spin_for(round: u8) -> i32 {
    for _ in 0..u32::from(round % 16) * 2_000 {
        core::hint::spin_loop();
    }
    0
}

/// Holds 2 MiB of ones marked `MADV_WIPEONFORK`, says `ready` and, if it
/// `asks`, asks for copies of itself: three with 1 MiB, too little to wipe
/// them, and one with 8 MiB. It, and each copy, tells what it reads there:
/// `kept` (ones), `wiped` (zeros) or `FAIL`.
fn secret(asks: bool) -> i32 {
    const LEN: usize = 2 << 20;
    let at = syscall(nr::MMAP, [0, LEN, 3, 0x22, usize::MAX, 0]);
    check(at > 0, "mmap");
    // SAFETY: the memory just mapped, writable, and nobody else's.
    let page = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, LEN) };
    check(
        syscall(nr::MADVISE, [at as usize, LEN, 18, 0, 0, 0]) == 0,
        "madvise",
    );
    page.fill(1);
    print(b"ready\n");
    rhizo_cells::sleep_ns(20_000_000);
    for n in 0..if asks { 4 } else { 0 } {
        let k = kernel_now();
        let mut p = Payload::new();
        p.u8(0);
        child(
            &mut p,
            &[b's', b'0' + n],
            if n < 3 { 1 } else { 8 },
            0,
            false,
            false,
            true,
        );
        send(k, SPAWN, p.get(), &[]);
        let (got, buf, fds, _) = reply_frame(k);
        if got <= 0 {
            break; // the copy
        }
        line(b"asked", errno_of(&buf));
        if n < 3 {
            rhizo_cells::sleep_ns(20_000_000);
            continue;
        }
        // This cell's end would end its copy: until the copy's channel ends.
        let mut byte = 0u8;
        let end = [fds[0] as usize, &raw mut byte as usize, 1, 0, 0, 0];
        check(syscall(nr::READ, end) == 0, "the copy's end");
    }
    let all = |byte: u8| page.iter().all(|&b| core::hint::black_box(b) == byte);
    print(match (all(1), all(0)) {
        (true, _) => b"kept\n",
        (_, true) => b"wiped\n",
        _ => b"FAIL\n",
    });
    0
}

/// With room for two children, which end by themselves at about the same
/// time: asks in one go for the promotion of both and for the next two. A
/// promotion refused, as the child is gone, leaves room for one of these.
/// Waits for good once one was promoted, having told how many were.
fn refill() -> i32 {
    let k = kernel_now();
    let label = |n: u8| [b'c', b'0' + n / 10, b'0' + n % 10];
    let spawn = |n: u8| {
        let mut p = Payload::new();
        p.u8(0);
        child(&mut p, &label(n), 1, 0, false, false, false);
        if !try_send(k, SPAWN, p.get(), &[]) {
            rhizo_cells::exit(0); // the first child, copied between the two
        }
    };
    let promote = |label: &[u8]| {
        let mut p = Payload::new();
        p.bytes(label);
        send(k, PROMOTE, p.get(), &[]);
    };
    let mut took = 0;
    let mut since = rhizo_cells::now_ns();
    let mut promoted = 0;
    (0..2).for_each(spawn);
    for round in 0..24u8 {
        // The answers to the promotions and to the spawns; none in a new
        // child.
        let mut e = [0; 4];
        for _ in 0..if round == 0 { 2 } else { REFUSED + 4 } {
            let (n, buf, _, _) = reply_frame(k);
            if n <= 0 {
                // Runs a growing part of the time the last requests took,
                // until both end among the next.
                let until = rhizo_cells::now_ns() + took * u64::from(round) / 16;
                while rhizo_cells::now_ns() < until {}
                return 0;
            }
            e = [e[1], e[2], e[3], errno_of(&buf)];
        }
        // The handle on a child that is gone is refused.
        let gone = |e: isize| e == ENOENT || e == EACCES;
        let room = match round {
            0 => 2,
            _ => e[..2].iter().filter(|&&e| gone(e)).count(),
        };
        let made = e[2..].iter().filter(|&&e| e == 0).count();
        // One more is made only if the first of them is gone already: it
        // ended between two of the host's looks.
        let more = made > room && {
            promote(&label(2 * round));
            !gone(errno_of(&reply_frame(k).1))
        };
        if made < room || more || !e[..2].iter().all(|&e| e == 0 || gone(e)) {
            line(b"FAIL gone children", room as isize);
            e.iter().for_each(|&e| line(b"answer", e));
            return 1;
        }
        if room < 2 {
            promoted = 2 - room;
            break; // the room of the one promoted went with it
        }
        let now = rhizo_cells::now_ns();
        (took, since) = ((now - since).min(200_000_000), now);
        // Of no child: they take the time in which these two end.
        (0..REFUSED).for_each(|_| promote(b"none"));
        let first = 2 * round;
        (first..first + 2).for_each(|n| promote(&label(n)));
        (first + 2..first + 4).for_each(spawn);
    }
    line(b"promoted", promoted as isize);
    reply_frame(k);
    0
}

/// A handle that names no cell, and one whose cell is gone.
const ENOENT: isize = 2;
const EACCES: isize = 13;

/// Requests of [`refill`] that only take time.
const REFUSED: usize = 8;

fn escape() -> i32 {
    let k = kernel_now();
    let named = |l: &[u8]| {
        let mut p = Payload::new();
        p.bytes(l);
        p
    };
    let mut wide = named(b"self");
    wide.u8(2).u8(0);
    line(b"narrow self", ask(k, NARROW, wide.get(), &[]).0);
    line(
        b"promote self",
        ask(k, PROMOTE, named(b"self").get(), &[]).0,
    );
    let mut up = named(b"self");
    up.u8(1).bytes(b"parent");
    line(b"reparent self", ask(k, REPARENT, up.get(), &[]).0);
    let mut down = named(b"parent");
    down.u8(1).bytes(b"self");
    line(b"reparent parent", ask(k, REPARENT, down.get(), &[]).0);
    let mut p = Payload::new();
    p.u8(1).bytes(b"self").u16(1 << 3).bytes(b"me");
    line(b"control self", ask(k, DERIVE, p.get(), &[]).0);
    let wider = fork(b"wide", true, false, false);
    line(b"wider child", ask(k, SPAWN, wider.get(), &[]).0);
    0
}

/// The `inherits` mode: forks of itself that inherit what it holds.
fn inherits() -> i32 {
    let n = |i| rhizo_cells::arg(i).map_or(0, rhizo_cells::number);
    let (all, mib, times) = (n(2) << 20, n(3) as u64, n(4) as u8);
    let take = |bytes: usize| {
        let p = syscall(nr::MMAP, [0, bytes, 3, 0x22, usize::MAX, 0]);
        for at in (0..bytes).step_by(4096).take_while(|_| p > 0) {
            // SAFETY: inside the mapping just made.
            unsafe { ((p as usize + at) as *mut u64).write_volatile(1) };
        }
        p
    };
    let go = [AT_FDCWD, c"/go".as_ptr() as usize, 0, 0, 0, 0];
    while syscall(nr::OPENAT, go) < 0 {
        rhizo_cells::sleep_ns(1_000_000);
    }
    let k = kernel_now();
    for i in 0..times {
        let p = take(all);
        let mut asked = Payload::new();
        asked
            .u8(0)
            .bytes(&[b'i', b'0' + i])
            .u64(mib << 20)
            .u64(u64::MAX)
            .u32(0) // sockets
            .u32(0) // descendants
            .u8(0) // egress `none`
            .u8(0) // ceiling: the egress policy
            .u8(0) // cascade
            .u8(0) // no kernel endpoint
            .u32(0)
            .u8(0);
        send(k, SPAWN, asked.get(), &[]);
        let (n, buf, ..) = reply_frame(k);
        if n <= 0 {
            while take(1 << 20) > 0 {}
            print(b"held\n");
            break;
        }
        let refused = errno_of(&buf);
        line(b"fork", refused);
        if refused != 0 {
            break;
        }
        syscall(nr::MUNMAP, [p as usize, all, 0, 0, 0, 0]);
    }
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(3_600_000_000_000);
    }
}

fn kinds() -> i32 {
    let k = kernel_now();
    send(k, SPAWN, fork(b"f", false, false, false).get(), &[]);
    let (n, buf, _, _) = reply_frame(k);
    if n <= 0 {
        print(b"forked\n");
        return 0;
    }
    match errno_of(&buf) {
        0 => line(b"fork 0", value_of(&buf)),
        e => line(b"fork", e),
    }
    done(k, b"program", SPAWN, program(b"/hello", b"p").get());
    done(k, b"template", SPAWN, template(b"t", 8, 0).get());
    // Its children end with it.
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn many() -> i32 {
    let k = kernel_now();
    let mib = arg(2).map_or(0, rhizo_cells::number) as u64;
    let made = (0..26).take_while(|n| {
        let label = [b'a' + n];
        ask(k, SPAWN, template(&label, mib, 0).get(), &[]).0 == 0
    });
    line(b"made", made.count() as isize);
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

/// Takes argument 2 MiB and prints `filled`; once it has the file `/go`,
/// writes the first argument 3 of them again, asking for a fork of itself,
/// refused, before each; prints `wrote`.
fn copies() -> i32 {
    let mib = |n| arg(n).map_or(0, rhizo_cells::number);
    let p = syscall(nr::MMAP, [0, mib(2) << 20, 3, 0x22, usize::MAX, 0]);
    check(p > 0, "mmap");
    let write = |mib: usize| {
        for page in 0..256 {
            let at = p as usize + (mib << 20) + page * 4096;
            // SAFETY: inside the mapping.
            unsafe { (at as *mut u64).write_volatile(1) };
        }
    };
    (0..mib(2)).for_each(write);
    print(b"filled\n");
    let go = [AT_FDCWD, c"/go".as_ptr() as usize, 0, 0, 0, 0];
    while syscall(nr::OPENAT, go) < 0 {
        rhizo_cells::sleep_ns(1_000_000);
    }
    let k = kernel_now();
    for mib in 0..mib(3) {
        send(k, SPAWN, fork(b"f", false, false, false).get(), &[]);
        let (_, buf, _, _) = reply_frame(k);
        check(errno_of(&buf) == 122, "a fork is refused");
        write(mib);
    }
    print(b"wrote\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn stale() -> i32 {
    let k = open_kernel();
    done(k, b"template", SPAWN, template(b"t", 8, 0).get());
    0
}

/// An `add` of `module` at version prefix `version` as `label`, asking
/// for 1 MiB, one socket and no descendants.
fn add(module: &[u8], version: &[u8], label: &[u8]) -> Payload {
    let mut p = Payload::new();
    p.bytes(module)
        .bytes(version)
        .bytes(label)
        .u64(1 << 20)
        .u64(u64::MAX)
        .u32(1)
        .u32(0);
    p
}

/// Adds `python` with `ns` of CPU time, and again each time the host wakes
/// it, until refused; tells what each add gave.
fn again(ns: u64) -> i32 {
    let k = kernel_now();
    for round in 0..100u8 {
        let mut p = Payload::new();
        p.bytes(b"python").bytes(b"3");
        p.bytes(&[b'm', b'0' + round / 10, b'0' + round % 10]);
        p.u64(1 << 20).u64(ns).u32(1).u32(1);
        let e = ask(k, ADD, p.get(), &[]).0;
        line(b"add", e);
        if e != 0 {
            break;
        }
        rhizo_cells::sleep_ns(3_600_000_000_000);
    }
    0
}

/// For `keep-kernel-endpoint`: suspended, resumed, copied or loaded on the
/// way. `busy`: 2000 adds of a module that is not there, each answered.
/// Else an add of `lua`, then `python` and a child each time the host wakes
/// it, on the endpoint it has open or, if that closed, on the one given.
fn resumed() -> i32 {
    let mut k = kernel_now();
    if rhizo_cells::arg(2).is_some() {
        for _ in 0..2000 {
            let e = ask(k, ADD, add(b"missing", b"", b"none").get(), &[]).0;
            check(e == 13, "one answer, that of its policy");
        }
        return 0;
    }
    line(b"lua", ask(k, ADD, add(b"lua", b"", b"lua").get(), &[]).0);
    for round in b'0'..=b'9' {
        let module = add(b"python", b"3", &[b'm', round]);
        if !try_send(k, ADD, module.get(), &[]) {
            print(b"closed\n");
            k = kernel_now();
            send(k, ADD, module.get(), &[]);
        }
        line(b"add", reply(k).0);
        let child = program(b"/hello", &[b'c', round]);
        line(b"spawn", ask(k, SPAWN, child.get(), &[]).0);
        print(b"ready\n");
        rhizo_cells::sleep_ns(3_600_000_000_000);
    }
    0
}

/// The memory, the CPU time and the sockets of limits that start at `at`:
/// what a line says of a request without each, where it is and its length.
fn lacking(at: usize) -> [(&'static [u8], usize, usize); 3] {
    [
        (b"no memory", at, 8),
        (b"no cpu", at + 8, 8),
        (b"no sockets", at + 16, 4),
    ]
}

/// An entry of a delegated policy: module, version prefix, memory cap in
/// MiB ([`NO_CAP`]: none) and `allow` bits.
type Allowed<'a> = (&'a [u8], &'a [u8], u64, u8);

/// No cap on an entry's memory.
const NO_CAP: u64 = u64::MAX >> 20;
/// `allow` bits of an entry (`rhizo_control::cell::allow`).
const ASK: u8 = 1;
const GRANTED: u8 = 1 << 1;
const UNSIGNED: u8 = 1 << 2;

/// An `add` of `module` as `label` (1 MiB and one socket asked: the
/// module's least limits) delegating `children`, `mib` MiB and `sockets`
/// sockets, approved by the host if `host` (else the parent), and
/// `entries`.
fn delegate(
    module: &[u8],
    label: &[u8],
    (children, mib, sockets): (u32, u64, u32),
    host: bool,
    entries: &[Allowed<'_>],
) -> Payload {
    let mut p = add(module, b"", label);
    p.u32(children)
        .u64(mib << 20)
        .u64(u64::MAX)
        .u32(sockets)
        .u8(host as u8)
        .u32(entries.len() as u32);
    for (module, version, cap, flags) in entries {
        p.bytes(module)
            .bytes(version)
            .u64(if *cap == NO_CAP { u64::MAX } else { cap << 20 })
            .u64(u64::MAX)
            .u32(u32::MAX)
            .u8(*flags);
    }
    p
}

/// An `add` of `coder` as `coder` delegating two children, `mib` MiB and
/// four sockets, with the parent approving, and `entries`.
fn delegating(mib: u64, entries: &[Allowed<'_>]) -> Payload {
    delegate(b"coder", b"coder", (2, mib, 4), false, entries)
}

fn delegator() -> i32 {
    let k = open_kernel();
    let refused = [
        (
            &b"lacks"[..],
            delegating(8, &[(b"requests", b"", NO_CAP, 0)]),
        ),
        (b"slice", delegating(32, &[(b"python", b"3", NO_CAP, 0)])),
        (
            b"granted",
            delegating(8, &[(b"python", b"3", NO_CAP, GRANTED)]),
        ),
    ];
    for (what, p) in &refused {
        line(what, ask(k, ADD, p.get(), &[]).0);
    }
    let entries: [Allowed<'_>; 3] = [
        (b"python", b"3", NO_CAP, 0),
        (b"numpy", b"", NO_CAP, 0),
        (b"net", b"", NO_CAP, 0),
    ];
    done(k, b"coder", ADD, delegating(8, &entries).get());
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn overseer() -> i32 {
    let k = open_kernel();
    line(b"approvals", ask(k, APPROVALS, &[], &[]).0);
    let entries = [(&b"python"[..], &b"3"[..], NO_CAP, ASK)];
    let slice = (1, 4, 2);
    done(
        k,
        b"coder",
        ADD,
        delegate(b"coder", b"coder", slice, false, &entries).get(),
    );
    rhizo_cells::sleep_ns(3_600_000_000_000);
    line(b"yes", ask(k, ANSWER, answer(1, true).get(), &[]).0);
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn coder() -> i32 {
    let k = open_kernel();
    done(k, b"python", ADD, add(b"python", b"", b"py").get());
    done(k, b"numpy", ADD, add(b"numpy", b"", b"np").get());
    line(
        b"third",
        ask(k, ADD, add(b"python", b"", b"py2").get(), &[]).0,
    );
    line(b"net", ask(k, ADD, add(b"net", b"", b"net").get(), &[]).0);
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn modules() -> i32 {
    let k = open_kernel();
    done(k, b"add", ADD, add(b"python", b"", b"py").get());
    let path = b"/run/rhizo/chan/py\0";
    let py = syscall(
        nr::OPENAT,
        [AT_FDCWD, path.as_ptr() as usize, O_RDWR, 0, 0, 0],
    );
    check(py >= 0, "open the module's channel");
    check(write(py as usize, b"ping") == 4, "send to the module");
    show(b"py", py as usize);
    let refused = [
        (&b"again"[..], add(b"python", b"", b"py")),
        (b"unlisted", add(b"ruby", b"", b"rb")),
        (b"missing", add(b"lua", b"", b"lua")),
        (b"old", add(b"python", b"2", b"py0")),
        (b"capped", add(b"big", b"", b"big")),
        (b"wide", add(b"net", b"", b"net")),
    ];
    for (what, p) in &refused {
        line(what, ask(k, ADD, p.get(), &[]).0);
    }
    done(k, b"second", ADD, add(b"python", b"3", b"py2").get());
    line(
        b"third",
        ask(k, ADD, add(b"python", b"", b"py3").get(), &[]).0,
    );
    print(b"done\n");
    rhizo_cells::sleep_ns(3_600_000_000_000);
    line(
        b"dropped",
        ask(k, ADD, add(b"python", b"", b"py4").get(), &[]).0,
    );
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

/// Reads one approval request on `fd`: its number, and prints `asked M V
/// L C`.
fn asked(fd: usize) -> u32 {
    let mut buf = [0u8; 512];
    let n = syscall(
        nr::READ,
        [fd, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0],
    );
    check(
        n > 12 && buf[..4] == [1, b'Z', VERSION, 0x30],
        "an approval request",
    );
    let id = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let cell = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
    let mut at = 16;
    let mut field = || {
        let len = u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]) as usize;
        at += 4 + len;
        (at - len, at)
    };
    let (label, module, version) = (field(), field(), field());
    print(b"asked");
    for (from, to) in [module, version, label] {
        print(b" ");
        print(&buf[from..to]);
    }
    line(b"", cell as isize);
    id
}

/// The payload of an `answer` to approval request `id`.
fn answer(id: u32, approve: bool) -> Payload {
    let mut p = Payload::new();
    p.u32(id).u8(approve as u8);
    p
}

fn approver() -> i32 {
    let k = open_kernel();
    rhizo_cells::sleep_ns(3_600_000_000_000);
    line(b"approvals", ask(k, APPROVALS, &[], &[]).0);
    line(b"again", ask(k, APPROVALS, &[], &[]).0);
    let path = b"/run/rhizo/approvals\0";
    let a = syscall(
        nr::OPENAT,
        [AT_FDCWD, path.as_ptr() as usize, O_RDWR, 0, 0, 0],
    );
    check(a >= 0, "open the approvals channel");
    let id = asked(a as usize);
    line(b"yes", ask(k, ANSWER, answer(id, true).get(), &[]).0);
    let id = asked(a as usize);
    line(b"no", ask(k, ANSWER, answer(id, false).get(), &[]).0);
    line(b"unknown", ask(k, ANSWER, answer(id, true).get(), &[]).0);
    asked(a as usize);
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn asks() -> i32 {
    let k = open_kernel();
    done(k, b"first", ADD, add(b"python", b"", b"a").get());
    line(
        b"second",
        ask(k, ADD, add(b"python", b"", b"b").get(), &[]).0,
    );
    send(k, ADD, add(b"python", b"", b"c").get(), &[]);
    send(k, ADD, add(b"python", b"", b"d").get(), &[]);
    line(b"busy", reply(k).0);
    line(b"third", reply(k).0);
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn once() -> i32 {
    let k = open_kernel();
    done(k, b"first", ADD, add(b"python", b"", b"a").get());
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

/// Opens `/run/rhizo/<path>` (NUL-terminated) for reading and writing.
fn open_rhizo(path: &[u8]) -> isize {
    syscall(
        nr::OPENAT,
        [AT_FDCWD, path.as_ptr() as usize, O_RDWR, 0, 0, 0],
    )
}

fn siblings() -> i32 {
    let k = open_kernel();
    done(k, b"req", ADD, add(b"req", b"", b"req").get());
    let req = open_rhizo(b"/run/rhizo/chan/req\0");
    check(req >= 0, "open the module's channel");
    show(b"asked", req as usize);
    done(k, b"docs", ADD, add(b"docs", b"", b"docs").get());
    let docs = open_rhizo(b"/run/rhizo/chan/docs\0");
    check(docs >= 0, "open the sibling's channel");
    let sent = send_fds(req as usize, b"here", &[docs as u32]);
    line(b"passed", err(sent));
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

/// Opens `path` (NUL-terminated) with `flags`.
fn open_with(path: &[u8], flags: usize) -> isize {
    syscall(
        nr::OPENAT,
        [AT_FDCWD, path.as_ptr() as usize, flags, 0o644, 0, 0],
    )
}

fn files() -> i32 {
    const O_WRONLY: usize = 1;
    const O_CREAT: usize = 0o100;
    let k = open_kernel();
    done(k, b"add", ADD, add(b"words", b"", b"w").get());
    let fd = open_with(b"/opt/modules/words/hello.txt\0", 0);
    check(fd >= 0, "open the module's file");
    show(b"read", fd as usize);
    let at = b"/opt/modules/words/hello.txt\0";
    line(b"write", err(open_with(at, O_WRONLY)));
    let new = b"/opt/modules/words/new.txt\0";
    line(b"create", err(open_with(new, O_WRONLY | O_CREAT)));
    line(
        b"again",
        ask(k, ADD, add(b"words", b"", b"w2").get(), &[]).0,
    );
    line(
        b"nochild",
        ask(k, ADD, add(b"pylib", b"", b"l").get(), &[]).0,
    );
    done(k, b"py", ADD, add(b"python", b"", b"py").get());
    done(k, b"pylib", ADD, add(b"pylib", b"", b"l").get());
    let mine = b"/opt/modules/pylib/lib.txt\0";
    line(b"mine", err(open_with(mine, 0)));
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn requester() -> i32 {
    let k = open_kernel();
    line(b"own", ask(k, ADD, add(b"python", b"", b"py").get(), &[]).0);
    let up = open_rhizo(b"/run/rhizo/chan/parent\0");
    check(up >= 0, "open the channel to the agent");
    check(write(up as usize, b"need docs") == 9, "ask the agent");
    let mut buf = [0u8; 64];
    let (n, fds, got) = recv_fds(up as usize, &mut buf);
    check(n >= 0, "the agent's answer");
    line(b"got", got as isize);
    if got > 0 {
        let docs = fds[0] as usize;
        check(write(docs, b"ping") == 4, "send to the sibling");
        show(b"docs", docs);
    }
    line(b"handle", err(open_rhizo(b"/run/rhizo/cell/docs\0")));
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn requests() -> i32 {
    let k = open_kernel();
    done(k, b"requests", ADD, add(b"requests", b"", b"rq").get());
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn refusals() -> i32 {
    let k = open_kernel();
    let refused = [
        (&b"unlisted"[..], add(b"ruby", b"", b"rb")),
        (b"unsigned", add(b"dev", b"", b"dev")),
        (b"wide", add(b"net", b"", b"net")),
        (b"memory", add(b"big", b"", b"big")),
    ];
    for (what, p) in &refused {
        line(what, ask(k, ADD, p.get(), &[]).0);
    }
    // After the module, no version and the label.
    for (what, at, len) in lacking(4 + 4 + 4 + 4 + 2) {
        let poor = add(b"bare", b"", b"br").without(at, len);
        line(what, ask(k, ADD, poor.get(), &[]).0);
    }
    done(k, b"add", ADD, add(b"python", b"", b"py").get());
    line(
        b"children",
        ask(k, ADD, add(b"python", b"", b"py2").get(), &[]).0,
    );
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

/// What `subset` delegates to `mid`: one child of 4 MiB and two sockets,
/// `python` 3.13 capped at 4 MiB and `sub`.
const MINE: [Allowed<'static>; 2] = [(b"python", b"3.13", 4, 0), (b"sub", b"", NO_CAP, 0)];

fn subset() -> i32 {
    let k = open_kernel();
    let slice = (1, 4, 2);
    line(
        b"approver",
        ask(
            k,
            ADD,
            delegate(b"mid", b"mid", slice, false, &MINE).get(),
            &[],
        )
        .0,
    );
    done(
        k,
        b"mid",
        ADD,
        delegate(b"mid", b"mid", slice, true, &MINE).get(),
    );
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn mid() -> i32 {
    let k = open_kernel();
    let refused: [(&[u8], Allowed<'_>); 5] = [
        (b"lacks", (b"ruby", b"", NO_CAP, 0)),
        (b"looser", (b"python", b"3", 4, 0)),
        (b"cap", (b"python", b"3.13", NO_CAP, 0)),
        (b"granted", (b"python", b"3.13", 4, GRANTED)),
        (b"unsigned", (b"python", b"3.13", 4, UNSIGNED)),
    ];
    let to_sub = |e: &Allowed<'_>| delegate(b"sub", b"sub", (0, 0, 0), true, &[*e]);
    for (what, e) in &refused {
        line(what, ask(k, ADD, to_sub(e).get(), &[]).0);
    }
    let within = (&b"python"[..], &b"3.13.1"[..], 2, ASK);
    done(k, b"sub", ADD, to_sub(&within).get());
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

/// xorshift64*: the same frames on every run and architecture.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Frames `fuzz` sends.
const FRAMES: u32 = 3000;

/// One frame of request `kind` with `payload` and identifier `id` into
/// `out`: its length.
fn framed(out: &mut [u8], kind: u8, id: u32, payload: &[u8]) -> usize {
    out[..4].copy_from_slice(&[1, b'Z', VERSION, kind]);
    out[4..8].copy_from_slice(&id.to_le_bytes());
    out[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    out[12..12 + payload.len()].copy_from_slice(payload);
    12 + payload.len()
}

fn fuzz() -> i32 {
    const INTERESTING: [u32; 6] = [0, 1, 0x7f, 0xffff, 0x7fff_ffff, u32::MAX];
    let k = open_kernel();
    let entries: [Allowed<'_>; 2] = [(b"python", b"", NO_CAP, 0), (b"python", b"3", 8, ASK)];
    let bases = [
        (ADD, add(b"python", b"", b"f")),
        (ADD, delegate(b"python", b"g", (1, 4, 2), false, &entries)),
        (ANSWER, answer(1, true)),
        (APPROVALS, Payload::new()),
        (SPAWN, fork(b"kid", false, true, true)),
    ];
    let mut rng = Rng(0x5eed_f0ad_d5ed);
    let (mut answered, mut made, mut unmoved) = (0u32, 0u32, 0u32);
    for id in 0..FRAMES {
        let mut frame = [0u8; 320];
        let (kind, p) = &bases[rng.below(bases.len())];
        let mut len = framed(&mut frame, *kind, id, p.get());
        for _ in 0..rng.below(4) {
            match rng.below(6) {
                0 if len > 0 => frame[rng.below(len)] = rng.next() as u8,
                1 => frame[3] = rng.next() as u8,
                2 => len = rng.below(len + 1),
                3 => {
                    let more = rng.below(frame.len() - len + 1);
                    for b in &mut frame[len..len + more] {
                        *b = rng.next() as u8;
                    }
                    len += more;
                }
                4 | 5 if len >= 4 => {
                    let at = rng.below(len - 3);
                    let v = INTERESTING[rng.below(INTERESTING.len())];
                    frame[at..at + 4].copy_from_slice(&v.to_le_bytes());
                }
                _ => {}
            }
        }
        // Most frames keep a length that matches, so their payloads are
        // read.
        if len >= 12 && rng.below(4) != 0 {
            frame[8..12].copy_from_slice(&(len as u32 - 12).to_le_bytes());
        }
        let fds: &[u32] = if rng.below(8) == 0 { &[k as u32] } else { &[] };
        // A kernel endpoint moves to no one, not even to the kernel.
        let sent = send_fds(k, &frame[..len], fds);
        if sent < 0 {
            check(sent == -1 && !fds.is_empty(), "refused only with EPERM");
            unmoved += 1;
            continue;
        }
        let (n, buf, _, _) = reply_frame(k);
        let header = len >= 12 && frame[..2] == [1, b'Z'];
        let want = match header {
            true => u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]),
            false => 0,
        };
        let got = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        check(
            n >= 12 && buf[..3] == [1, b'Z', VERSION] && got == want,
            "a reply to each frame, with its identifier",
        );
        match errno_of(&buf) {
            0 => made += 1,
            e => check(e > 0 && e < 4096, "an error number"),
        }
        answered += 1;
    }
    line(b"answered", answered as isize);
    line(b"made", made as isize);
    line(b"unmoved", unmoved as isize);
    print(b"done\n");
    rhizo_cells::sleep_ns(3_600_000_000_000);
    done(k, b"after", ADD, add(b"python", b"", b"last").get());
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn root() -> i32 {
    let k = open_kernel();
    done(k, b"net", ADD, add(b"net", b"", b"n").get());
    let (n, buf, _, _) = {
        send(k, ADD, add(b"net", b"", b"m").get(), &[]);
        reply_frame(k)
    };
    match n {
        n if n > 0 => line(b"again", errno_of(&buf)),
        n => line(b"again read", n),
    }
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn twice() -> i32 {
    let k = open_kernel();
    done(k, b"first", ADD, add(b"net", b"", b"n").get());
    rhizo_cells::sleep_ns(3_600_000_000_000);
    let label = arg(2).unwrap_or(b"n");
    done(k, b"again", ADD, add(b"net", b"", label).get());
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

/// Mode `refused-child`: each time the host wakes it, asks for a copy of
/// itself that is refused once it was made, each time for another reason,
/// and prints `refused E`: a handle with more rights than its own, two
/// handles with one label, a channel with the label of a handle, and no room
/// for the entry of the copy, for which the host fills its files.
fn refused_child() -> i32 {
    let k = open_kernel();
    let (_, ends, _) = ask(k, CHANNEL, &(SEND | RECEIVE).to_le_bytes(), &[]);
    let copy = |passed: &[u16], up: bool| {
        let mut p = Payload::new();
        p.u8(0).bytes(b"kid").u64(8 << 20).u64(u64::MAX);
        p.u32(1).u32(0); // one socket, no descendants
        p.u8(0).u8(0).u8(0).u8(0).u32(passed.len() as u32);
        for rights in passed {
            p.u8(0).u8(0).u16(*rights).bytes(b"a");
        }
        match up {
            true => p.u8(1).u16(SEND).bytes(b"a"),
            false => p.u8(0),
        };
        p
    };
    let asks = [
        copy(&[CARRY], false),
        copy(&[SEND, SEND], false),
        copy(&[SEND], true),
        copy(&[], false),
    ];
    for (n, p) in asks.iter().enumerate() {
        rhizo_cells::sleep_ns(3_600_000_000_000);
        let fds = &ends[..usize::from(n < 3)];
        line(b"refused", ask(k, SPAWN, p.get(), fds).0);
    }
    rhizo_cells::sleep_ns(3_600_000_000_000);
    0
}

fn child_each_wake() -> i32 {
    let k = kernel_now();
    let mut round: u32 = 0;
    loop {
        rhizo_cells::sleep_ns(3_600_000_000_000);
        let label = [
            b'c',
            b'0' + (round / 100 % 10) as u8,
            b'0' + (round / 10 % 10) as u8,
            b'0' + (round % 10) as u8,
        ];
        let mut p = Payload::new();
        p.u8(0);
        child(&mut p, &label, 8, 0, false, false, false);
        send(k, SPAWN, p.get(), &[]);
        let (n, buf, _, _) = reply_frame(k);
        if n <= 0 {
            return 0;
        }
        let e = errno_of(&buf);
        if e != 0 && rhizo_cells::arg(2) == Some(b"goes-on") {
            line(b"refused", e);
            continue;
        }
        check(e == 0, "a child");
        if rhizo_cells::arg(2) == Some(b"lets-go") {
            let mut path = *b"/run/rhizo/cell/c000\0";
            path[16..20].copy_from_slice(&label);
            let gone = syscall(UNLINKAT, [AT_FDCWD, path.as_ptr() as usize, 0, 0, 0, 0]);
            check(gone == 0, "its handle dropped");
        }
        round += 1;
    }
}

/// Mode `busy KIND N`: asks for `N` children that spin, `KIND` being `copy`,
/// `program`, `template` or `module`, then prints `busy` and sleeps.
fn busy() -> i32 {
    let k = kernel_now();
    let kind = rhizo_cells::arg(2).unwrap_or_default();
    for i in 0..rhizo_cells::arg(3).map_or(0, rhizo_cells::number) {
        let label = [b'b', b'0' + i as u8];
        let mut p = Payload::new();
        match kind {
            b"copy" => _ = p.u8(0),
            b"program" => _ = p.u8(2).bytes(b"/spin").u32(1).bytes(b"/spin"),
            b"template" => _ = p.u8(1).bytes(b"tpl"),
            _ => p = add(b"busy", b"", &label),
        }
        if kind != b"module" {
            child(&mut p, &label, 4, 0, false, false, false);
        }
        send(k, if kind == b"module" { ADD } else { SPAWN }, p.get(), &[]);
        let (n, buf, _, _) = reply_frame(k);
        if n <= 0 {
            loop {
                core::hint::spin_loop(); // the copy
            }
        }
        check(errno_of(&buf) == 0, "a child");
    }
    print(b"busy\n");
    loop {
        rhizo_cells::sleep_ns(3_600_000_000_000);
    }
}

/// Mode `full-lockfile`.
fn full_lockfile() -> i32 {
    let k = open_kernel();
    let mut frame = [b'#'; 12 + 4 + (16 << 10)];
    let len = frame.len() - 12;
    frame[..4].copy_from_slice(&[1, b'Z', VERSION, LOCKFILE]);
    frame[4..8].copy_from_slice(&7u32.to_le_bytes());
    frame[8..12].copy_from_slice(&(len as u32).to_le_bytes());
    frame[12..16].copy_from_slice(&((len - 4) as u32).to_le_bytes());
    check(send_fds(k, &frame, &[]) >= 0, "send a request");
    line(b"full", reply(k).0);
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

/// What `lockfile` asks for.
const LOCK: &[u8] = b"rhizo-demo==1.0 \\\n    --hash=sha256:00\n";

fn lockfile() -> i32 {
    let k = open_kernel();
    // A frame of its own: past `send`'s buffer.
    let mut big = [0u8; 12 + 4 + (16 << 10) + 1];
    let len = big.len() - 12;
    big[..4].copy_from_slice(&[1, b'Z', VERSION, LOCKFILE]);
    big[4..8].copy_from_slice(&7u32.to_le_bytes());
    big[8..12].copy_from_slice(&(len as u32).to_le_bytes());
    big[12..16].copy_from_slice(&((len - 4) as u32).to_le_bytes());
    check(send_fds(k, &big, &[]) >= 0, "send a request");
    line(b"big", reply(k).0);
    line(b"empty", ask(k, LOCKFILE, &[0; 4], &[]).0);
    // Two at once: the kernel answers both before the host can take the
    // first.
    let mut p = Payload::new();
    p.bytes(LOCK);
    send(k, LOCKFILE, p.get(), &[]);
    send(k, LOCKFILE, p.get(), &[]);
    let (_, buf, _, _) = reply_frame(k);
    match errno_of(&buf) {
        0 => line(b"request 0", value_of(&buf)),
        e => line(b"request", e),
    }
    line(b"again", reply(k).0);
    print(b"done\n");
    loop {
        rhizo_cells::sleep_ns(50_000_000);
        send(k, LOCKFILE, p.get(), &[]);
        let (_, buf, _, _) = reply_frame(k);
        if errno_of(&buf) == 0 {
            line(b"after 0", value_of(&buf));
            break;
        }
    }
    loop {
        rhizo_cells::sleep_ns(1_000_000_000);
    }
}

fn main() -> i32 {
    match arg(1) {
        Some(b"basics") => basics(),
        Some(b"denied") => denied(),
        Some(b"flood") => flood(),
        Some(b"goes") => goes(),
        Some(b"work") => work(),
        Some(b"each-wake") => each_wake(),
        Some(b"tells") => tells(),
        Some(b"told") => told(),
        Some(b"spawn") => spawn(),
        Some(b"full") => full(),
        Some(b"retry") => retry(),
        Some(b"bomb") => bomb(),
        Some(b"escape") => escape(),
        Some(b"promoter") => promoter(false),
        Some(b"keeper") => promoter(true),
        Some(b"refill") => refill(),
        Some(b"secret") => secret(rhizo_cells::arg(2).is_some()),
        Some(b"kinds") => kinds(),
        Some(b"copies") => copies(),
        Some(b"many") => many(),
        Some(b"inherits") => inherits(),
        Some(b"stale") => stale(),
        Some(b"child") => child_each_wake(),
        Some(b"refused-child") => refused_child(),
        Some(b"modules") => {
            // Once the host gave it a file `/go`, if told to `wait`.
            let go = [AT_FDCWD, c"/go".as_ptr() as usize, 0, 0, 0, 0];
            while rhizo_cells::arg(2).is_some() && syscall(nr::OPENAT, go) < 0 {
                rhizo_cells::sleep_ns(1_000_000);
            }
            modules()
        }
        Some(b"again") => again(rhizo_cells::arg(2).map_or(0, rhizo_cells::number) as u64),
        Some(b"resumed") => resumed(),
        Some(b"approver") => approver(),
        Some(b"asks") => asks(),
        Some(b"once") => once(),
        Some(b"root") => root(),
        Some(b"programs") => programs(),
        Some(b"rounds") => rounds(),
        Some(b"stays") => stays(),
        Some(b"drops") => drops(),
        Some(b"late") => late(),
        Some(b"parents") => parents(),
        Some(b"twice") => twice(),
        Some(b"siblings") => siblings(),
        Some(b"busy") => busy(),
        Some(b"files") => files(),
        Some(b"requester") => requester(),
        Some(b"delegator") => delegator(),
        Some(b"overseer") => overseer(),
        Some(b"coder") => coder(),
        Some(b"requests") => requests(),
        Some(b"refusals") => refusals(),
        Some(b"subset") => subset(),
        Some(b"mid") => mid(),
        Some(b"fuzz") => fuzz(),
        Some(b"lockfile") => lockfile(),
        Some(b"full-lockfile") => full_lockfile(),
        _ => 2,
    }
}

rhizo_cells::entry!(main);
