//! A process that gives up what it does not need, for good (change
//! `confine-package-proxy`): every file outside one directory (Landlock),
//! and the system calls of [`REFUSED`] (seccomp).
//!
//! Call it with one thread: both hold for the calling thread and those it
//! starts.

use libc::{c_int, c_long, sock_filter, sock_fprog};
use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Memory a confined process may write, and descriptors it may hold.
const MEMORY: u64 = 512 << 20;
const DESCRIPTORS: u64 = 1024;

/// When a system call is refused. Arguments are compared by the 32 bits the
/// kernel reads of them.
#[derive(Debug, Clone, Copy)]
enum When {
    Always,
    /// The argument is one of these.
    Is(usize, &'static [u32]),
    /// The argument is anything else.
    IsNot(usize, u32),
    /// The argument is not this process's number.
    NotSelf(usize),
    /// The argument has one of these bits.
    Has(usize, u32),
    /// The argument has none of these bits.
    Lacks(usize, u32),
    /// The argument, a pointer, is given.
    Given(usize),
}
use When::{Always, Given, Has, Is, IsNot, Lacks, NotSelf};

// What `libc` has no name for, on one architecture or both. The numbers of
// calls newer than Linux 5.0 are the same on both.
const SYS_FCHMODAT2: c_long = 452;
const F_SETSIG: c_int = 10;
const F_SETOWN_EX: c_int = 15;
const FIOSETOWN: u32 = 0x8901;
const SIOCSPGRP: u32 = 0x8902;
const SYS_SETXATTRAT: c_long = 463;
const SYS_REMOVEXATTRAT: c_long = 466;
const SYS_OPEN_TREE_ATTR: c_long = 467;
const SYS_FILE_SETATTR: c_long = 469;

/// Every call refused. It is a list of what is refused because what the C
/// library and `rustls` call changes: a new call that reaches out of the
/// process belongs here.
const REFUSED: &[(c_long, When)] = &[
    // Connections other than those it is given: also the control socket, a
    // path that Landlock's file rules do not guard.
    (libc::SYS_socket, Always),
    (libc::SYS_socketpair, Always),
    (libc::SYS_connect, Always),
    (libc::SYS_bind, Always),
    (libc::SYS_listen, Always),
    // A socket whose connection ended connects again by sending so.
    (libc::SYS_sendto, Given(4)),
    (libc::SYS_sendto, Has(3, libc::MSG_FASTOPEN as u32)),
    (libc::SYS_sendmsg, Always),
    (libc::SYS_sendmmsg, Always),
    // They run other calls past the filter.
    (libc::SYS_io_uring_setup, Always),
    (libc::SYS_io_uring_enter, Always),
    (libc::SYS_io_uring_register, Always),
    // Other processes: one it leaves behind would outlive the end its parent
    // puts to it. Threads end with it.
    (libc::SYS_clone, Lacks(0, libc::CLONE_THREAD as u32)),
    #[cfg(target_arch = "x86_64")]
    (libc::SYS_fork, Always),
    #[cfg(target_arch = "x86_64")]
    (libc::SYS_vfork, Always),
    // Other programs, and other processes' memory.
    (libc::SYS_execve, Always),
    (libc::SYS_execveat, Always),
    (libc::SYS_ptrace, Always),
    (libc::SYS_process_vm_readv, Always),
    (libc::SYS_process_vm_writev, Always),
    (libc::SYS_process_madvise, Always),
    (libc::SYS_process_mrelease, Always),
    (libc::SYS_pidfd_open, Always),
    (libc::SYS_pidfd_getfd, Always),
    (libc::SYS_kcmp, Always),
    (libc::SYS_move_pages, Always),
    (libc::SYS_migrate_pages, Always),
    (libc::SYS_perf_event_open, Always),
    // Signals to other processes, also those the kernel sends for it once a
    // socket becomes readable.
    (libc::SYS_kill, NotSelf(0)),
    (libc::SYS_tgkill, NotSelf(0)),
    (libc::SYS_tkill, Always),
    (libc::SYS_rt_sigqueueinfo, Always),
    (libc::SYS_rt_tgsigqueueinfo, Always),
    (libc::SYS_pidfd_send_signal, Always),
    (
        libc::SYS_fcntl,
        Is(
            1,
            &[libc::F_SETOWN as u32, F_SETOWN_EX as u32, F_SETSIG as u32],
        ),
    ),
    // The same with `ioctl`, and typing on a terminal or taking one.
    (
        libc::SYS_ioctl,
        Is(
            1,
            &[
                FIOSETOWN,
                SIOCSPGRP,
                libc::TIOCSTI as u32,
                libc::TIOCLINUX as u32,
                libc::TIOCSCTTY as u32,
            ],
        ),
    ),
    // Memory that is not counted as this process's to write ([`MEMORY`]).
    (libc::SYS_memfd_create, Always),
    (libc::SYS_memfd_secret, Always),
    (libc::SYS_mmap, Has(3, libc::MAP_SHARED as u32)),
    // They take another process's number.
    (libc::SYS_prlimit64, IsNot(0, 0)),
    (libc::SYS_sched_setaffinity, Always),
    (libc::SYS_sched_setscheduler, Always),
    (libc::SYS_sched_setparam, Always),
    (libc::SYS_sched_setattr, Always),
    (libc::SYS_setpriority, Always),
    (libc::SYS_ioprio_set, Always),
    // Shared with the user's other programs, and no file.
    (libc::SYS_add_key, Always),
    (libc::SYS_request_key, Always),
    (libc::SYS_keyctl, Always),
    (libc::SYS_shmget, Always),
    (libc::SYS_shmat, Always),
    (libc::SYS_shmctl, Always),
    (libc::SYS_msgget, Always),
    (libc::SYS_msgsnd, Always),
    (libc::SYS_msgrcv, Always),
    (libc::SYS_msgctl, Always),
    (libc::SYS_semget, Always),
    (libc::SYS_semop, Always),
    (libc::SYS_semtimedop, Always),
    (libc::SYS_semctl, Always),
    (libc::SYS_mq_open, Always),
    (libc::SYS_mq_unlink, Always),
    // What Landlock does not refuse of files outside: `truncate` before
    // Linux 6.2, the others ever.
    (libc::SYS_truncate, Always),
    (libc::SYS_fchmod, Always),
    (libc::SYS_fchmodat, Always),
    (SYS_FCHMODAT2, Always),
    (libc::SYS_fchown, Always),
    (libc::SYS_fchownat, Always),
    (libc::SYS_setxattr, Always),
    (libc::SYS_lsetxattr, Always),
    (libc::SYS_fsetxattr, Always),
    (SYS_SETXATTRAT, Always),
    (libc::SYS_removexattr, Always),
    (libc::SYS_lremovexattr, Always),
    (libc::SYS_fremovexattr, Always),
    (SYS_REMOVEXATTRAT, Always),
    (SYS_FILE_SETATTR, Always),
    (libc::SYS_utimensat, Always),
    (libc::SYS_inotify_add_watch, Always),
    (libc::SYS_fanotify_init, Always),
    (libc::SYS_fanotify_mark, Always),
    #[cfg(target_arch = "x86_64")]
    (libc::SYS_chmod, Always),
    #[cfg(target_arch = "x86_64")]
    (libc::SYS_chown, Always),
    #[cfg(target_arch = "x86_64")]
    (libc::SYS_lchown, Always),
    #[cfg(target_arch = "x86_64")]
    (libc::SYS_utime, Always),
    #[cfg(target_arch = "x86_64")]
    (libc::SYS_utimes, Always),
    #[cfg(target_arch = "x86_64")]
    (libc::SYS_futimesat, Always),
    // More rights, fewer rules, or the kernel's log.
    (libc::SYS_bpf, Always),
    (libc::SYS_mount, Always),
    (libc::SYS_umount2, Always),
    (libc::SYS_pivot_root, Always),
    (libc::SYS_chroot, Always),
    (libc::SYS_open_tree, Always),
    (SYS_OPEN_TREE_ATTR, Always),
    (libc::SYS_move_mount, Always),
    (libc::SYS_mount_setattr, Always),
    (libc::SYS_fsopen, Always),
    (libc::SYS_fsconfig, Always),
    (libc::SYS_fsmount, Always),
    (libc::SYS_fspick, Always),
    (libc::SYS_setns, Always),
    (libc::SYS_unshare, Always),
    (libc::SYS_clone, Has(0, NAMESPACES)),
    (libc::SYS_prctl, IsNot(0, libc::PR_SET_NAME as u32)),
    (libc::SYS_syslog, Always),
];

/// What a process that opens connections ([`connecting`]) may do of
/// [`REFUSED`]: connect, with sockets that [`TCP`] leaves it.
const CONNECTS: &[c_long] = &[libc::SYS_socket, libc::SYS_connect];
/// The sockets refused to it: all but TCP over IPv4. One of a path would reach
/// the control socket, which Landlock's file rules do not guard.
const TCP: &[(c_long, When)] = &[
    (libc::SYS_socket, IsNot(0, libc::AF_INET as u32)),
    (
        libc::SYS_socket,
        IsNot(1, (libc::SOCK_STREAM | libc::SOCK_CLOEXEC) as u32),
    ),
];

/// What a confined process is for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum For {
    /// The calls of [`REFUSED`] are refused.
    Serving,
    /// The same, but it opens connections of its own.
    Connecting,
    /// All but the calls of [`ALONE`] are.
    Alone,
}

/// The only calls of a process that needs no more than what it has open
/// ([`alone`]), where [`REFUSED`] has nothing against them: a list, as a new
/// call is then refused. Those of the C library and of Rust's: memory, the end
/// of the process, and a lock found taken.
const ALONE: &[c_long] = &[
    libc::SYS_read,
    libc::SYS_pread64,
    libc::SYS_recvfrom,
    libc::SYS_write,
    libc::SYS_sendto,
    libc::SYS_close,
    libc::SYS_mmap,
    libc::SYS_munmap,
    libc::SYS_mremap,
    libc::SYS_mprotect,
    libc::SYS_madvise,
    libc::SYS_brk,
    libc::SYS_futex,
    libc::SYS_sched_yield,
    libc::SYS_getrandom,
    libc::SYS_clock_gettime,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_restart_syscall,
    libc::SYS_sigaltstack,
    libc::SYS_getpid,
    libc::SYS_gettid,
    libc::SYS_tgkill,
    libc::SYS_exit,
    libc::SYS_exit_group,
];

/// The flags of `clone` that make a namespace.
const NAMESPACES: u32 = (libc::CLONE_NEWUSER
    | libc::CLONE_NEWNS
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWNET
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUTS
    | libc::CLONE_NEWCGROUP) as u32;

#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xc000_00b7;

/// The rules of a process that is `to` do so.
fn refused(to: For) -> impl Iterator<Item = &'static (c_long, When)> {
    let connects = to == For::Connecting;
    let all = REFUSED.iter();
    all.filter(move |(nr, _)| !(connects && CONNECTS.contains(nr)))
        .chain(if connects { TCP } else { &[] })
}

/// The filter that refuses the calls a process that is `to` do so may not
/// make, with error `errno`.
fn filter(to: For, errno: u32) -> Vec<sock_filter> {
    use libc::{BPF_ABS, BPF_JEQ, BPF_JGE, BPF_JMP, BPF_JSET, BPF_K, BPF_LD, BPF_RET, BPF_W};
    let op = |code: u32, k: u32, jt: u8, jf: u8| sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    };
    let load = |at: usize| op(BPF_LD | BPF_W | BPF_ABS, at as u32, 0, 0);
    // Goes on `jt` instructions later if true, `jf` later if not.
    let jump = |test: u32, k: u32, jt: u8, jf: u8| op(BPF_JMP | test | BPF_K, k, jt, jf);
    let ret = |k: u32| op(BPF_RET | BPF_K, k, 0, 0);
    let refuse = |errno: u32| ret(libc::SECCOMP_RET_ERRNO | errno);
    // In `seccomp_data`: the call, the architecture, and the lower half of
    // each argument.
    let (call, arch, arg) = (0, 4, |i: usize| 16 + 8 * i);
    // Another architecture's calls have other numbers, and `x32`'s have a
    // bit of their own.
    let mut out = vec![
        load(arch),
        jump(BPF_JEQ, ARCH, 1, 0),
        ret(libc::SECCOMP_RET_KILL_PROCESS),
        load(call),
        jump(BPF_JGE, 0x4000_0000, 0, 1),
        ret(libc::SECCOMP_RET_KILL_PROCESS),
        // Its flags are in memory, which no filter reads: the C library
        // calls `clone` where this one does not exist.
        jump(BPF_JEQ, libc::SYS_clone3 as u32, 0, 1),
        refuse(libc::ENOSYS as u32),
    ];
    for &(nr, when) in refused(to) {
        // Each ends where the next instruction refuses, or skips it.
        let test = match when {
            Always => vec![],
            Is(i, values) => {
                let mut test = vec![load(arg(i))];
                for (k, &v) in values.iter().enumerate() {
                    let left = values.len() - 1 - k;
                    test.push(jump(BPF_JEQ, v, left as u8, u8::from(left == 0)));
                }
                test
            }
            IsNot(i, v) => vec![load(arg(i)), jump(BPF_JEQ, v, 1, 0)],
            NotSelf(i) => vec![load(arg(i)), jump(BPF_JEQ, std::process::id(), 1, 0)],
            Has(i, bits) => vec![load(arg(i)), jump(BPF_JSET, bits, 0, 1)],
            Lacks(i, bits) => vec![load(arg(i)), jump(BPF_JSET, bits, 1, 0)],
            Given(i) => vec![
                load(arg(i)),
                jump(BPF_JEQ, 0, 0, 2),
                load(arg(i) + 4),
                jump(BPF_JEQ, 0, 1, 0),
            ],
        };
        out.push(load(call));
        out.push(jump(BPF_JEQ, nr as u32, 0, test.len() as u8 + 1));
        out.extend(test);
        out.push(refuse(errno));
    }
    if to == For::Alone {
        out.push(load(call));
        for &nr in ALONE {
            out.push(jump(BPF_JEQ, nr as u32, 0, 1));
            out.push(ret(libc::SECCOMP_RET_ALLOW));
        }
        out.push(refuse(errno));
        return out;
    }
    out.push(ret(libc::SECCOMP_RET_ALLOW));
    out
}

fn check(what: &str, returned: c_long) -> Result<c_long, String> {
    match returned {
        -1 => Err(format!("{what}: {}", io::Error::last_os_error())),
        n => Ok(n),
    }
}

fn prctl(what: &str, option: c_int, value: u64) -> Result<(), String> {
    // SAFETY: the options used here take numbers, no pointer.
    let done = unsafe { libc::prctl(option, value, 0u64, 0u64, 0u64) };
    check(what, done.into()).map(drop)
}

/// Whether the running kernel has Landlock, on.
pub fn keeps_files() -> bool {
    const VERSION: u32 = 1;
    // SAFETY: with this flag the call reads no memory.
    unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0usize, 0usize, VERSION) > 0 }
}

/// Leaves this process the files under `dir`, to read, write, make and
/// delete there, and no other. Files already open stay so.
fn keep_files(dir: &Path) -> Result<(), String> {
    // Those of Landlock's first version, by their bits: what is not allowed
    // of them is refused.
    let all: u64 = (1 << 13) - 1;
    const WRITE_FILE: u64 = 1 << 1;
    const READ_FILE: u64 = 1 << 2;
    const READ_DIR: u64 = 1 << 3;
    const REMOVE_FILE: u64 = 1 << 5;
    const MAKE_REG: u64 = 1 << 8;
    const RULE_PATH_BENEATH: c_int = 1;
    #[repr(C, packed)]
    struct Beneath {
        allowed: u64,
        dir: c_int,
    }
    let path = CString::new(dir.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    // SAFETY: `path` is a string that ends in NUL; the descriptors that the
    // calls return are nobody else's.
    let (dir, rules) = unsafe {
        let dir = libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC);
        let dir = OwnedFd::from_raw_fd(check("the cache", dir.into())? as c_int);
        let rules = libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &raw const all,
            size_of::<u64>(),
            0,
        );
        (
            dir,
            OwnedFd::from_raw_fd(check("Landlock", rules)? as c_int),
        )
    };
    let beneath = Beneath {
        allowed: READ_FILE | READ_DIR | WRITE_FILE | REMOVE_FILE | MAKE_REG,
        dir: dir.as_raw_fd(),
    };
    // SAFETY: `beneath` is laid out as the kernel's structure, and both
    // descriptors are open.
    unsafe {
        let added = libc::syscall(
            libc::SYS_landlock_add_rule,
            rules.as_raw_fd(),
            RULE_PATH_BENEATH,
            &raw const beneath,
            0,
        );
        check("Landlock's rule", added)?;
        let held = libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0);
        check("Landlock", held).map(drop)
    }
}

/// Gives up root's rights, if this process has them.
fn drop_capabilities() -> Result<(), String> {
    const VERSION_3: u32 = 0x2008_0522;
    let (header, none) = ([VERSION_3, 0], [0u32; 6]);
    // SAFETY: both are laid out as the kernel's structures: a version and a
    // process (0: this one), then three sets of two halves.
    let done = unsafe { libc::syscall(libc::SYS_capset, header.as_ptr(), none.as_ptr()) };
    check("its capabilities", done).map(drop)
}

/// Closes what this process was not given; the parent's own descriptors
/// close at `exec`, one it was itself started with may not.
pub fn keep_only(given: &[RawFd]) -> io::Result<()> {
    let open: Vec<RawFd> = std::fs::read_dir("/proc/self/fd")?
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    for fd in open {
        if fd > 2 && !given.contains(&fd) {
            // SAFETY: nothing in this process owns it: it has made no
            // descriptor yet but the listing's, closed by now.
            unsafe { libc::close(fd) };
        }
    }
    Ok(())
}

/// Confines this process: the files under `dir` only, if given, and none of
/// the calls of [`REFUSED`].
pub fn confine(dir: Option<&Path>) -> Result<(), String> {
    confine_with(dir, For::Serving, MEMORY, libc::EPERM as u32)
}

/// Confines this process as [`confine`] does, but that it may open TCP
/// connections.
pub fn connecting(dir: Option<&Path>) -> Result<(), String> {
    confine_with(dir, For::Connecting, MEMORY, libc::EPERM as u32)
}

/// Confines this process to what it has open, with `memory` bytes to write:
/// the calls of [`ALONE`] and no other. None takes a path, so it needs no
/// Landlock.
pub fn alone(memory: u64) -> Result<(), String> {
    confine_with(None, For::Alone, memory, libc::EPERM as u32)
}

fn confine_with(dir: Option<&Path>, to: For, memory: u64, errno: u32) -> Result<(), String> {
    prctl("no new rights", libc::PR_SET_NO_NEW_PRIVS, 1)?;
    if let Some(dir) = dir {
        keep_files(dir)?;
    }
    drop_capabilities()?;
    for (what, resource, most) in [
        ("a limit of memory", libc::RLIMIT_DATA, memory),
        ("a limit of descriptors", libc::RLIMIT_NOFILE, DESCRIPTORS),
        ("no core dump", libc::RLIMIT_CORE, 0),
    ] {
        let mut now = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `now` is writable for the call, and only read by the next.
        unsafe {
            check(what, libc::getrlimit(resource, &raw mut now).into())?;
            // One without rights cannot raise what it was started with.
            now.rlim_max = now.rlim_max.min(most);
            now.rlim_cur = now.rlim_max;
            check(what, libc::setrlimit(resource, &raw const now).into())?;
        }
    }
    prctl("not to be read", libc::PR_SET_DUMPABLE, 0)?;
    let mut filter = filter(to, errno);
    let program = sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_mut_ptr(),
    };
    // SAFETY: `program` names `filter`, alive through the call, which
    // copies it.
    let done = unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            u64::from(libc::SECCOMP_MODE_FILTER),
            &raw const program,
        )
    };
    check("seccomp", done.into()).map(drop)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::process::{Command, Stdio};

    /// An error number no system call answers, so that a refusal of the
    /// kernel's own is not taken for one of the filter's.
    const MARK: c_int = 4000;
    /// The hidden command of the confined test process.
    pub const COMMAND: &str = "__test-confined";

    /// Calls refused for an argument: each breaks one rule of [`REFUSED`].
    fn attempts(parent: c_long) -> Vec<(c_long, [c_long; 6])> {
        let text = c"x".as_ptr() as c_long;
        // A socket's address that names no family, which ends a connection.
        let address = [0u8; 16].as_ptr() as c_long;
        let own = |cmd: c_int| (libc::SYS_fcntl, [0, cmd.into(), parent, 0, 0, 0]);
        let ioctl = |r: u64| (libc::SYS_ioctl, [0, r as c_long, text, 0, 0, 0]);
        let flag = |f: c_int| (libc::SYS_clone, [f.into(), 0, 0, 0, 0, 0]);
        let stream = libc::SOCK_STREAM | libc::SOCK_CLOEXEC;
        let socket = |f: c_int, t: c_int| (libc::SYS_socket, [f.into(), t.into(), 0, 0, 0, 0]);
        vec![
            socket(libc::AF_UNIX, stream),
            socket(libc::AF_INET6, stream),
            socket(libc::AF_VSOCK, stream),
            socket(libc::AF_INET, libc::SOCK_DGRAM),
            socket(libc::AF_INET, libc::SOCK_RAW | libc::SOCK_CLOEXEC),
            (libc::SYS_sendto, [0, text, 1, 0, address, 16]),
            // The upper half of a pointer alone.
            (libc::SYS_sendto, [0, text, 1, 0, 1 << 32, 16]),
            (
                libc::SYS_sendto,
                [0, text, 1, libc::MSG_FASTOPEN.into(), 0, 0],
            ),
            (libc::SYS_kill, [parent, 0, 0, 0, 0, 0]),
            (libc::SYS_kill, [-1, 0, 0, 0, 0, 0]),
            (libc::SYS_kill, [0, 0, 0, 0, 0, 0]),
            (libc::SYS_tgkill, [parent, parent, 0, 0, 0, 0]),
            (
                libc::SYS_mmap,
                [
                    0,
                    4096,
                    libc::PROT_WRITE.into(),
                    (libc::MAP_SHARED | libc::MAP_ANONYMOUS).into(),
                    -1,
                    0,
                ],
            ),
            own(libc::F_SETOWN),
            own(F_SETOWN_EX),
            own(F_SETSIG),
            // The kernel does not read the upper half of the command.
            (
                libc::SYS_fcntl,
                [0, c_long::from(libc::F_SETOWN) | 1 << 32, parent, 0, 0, 0],
            ),
            ioctl(FIOSETOWN.into()),
            ioctl(SIOCSPGRP.into()),
            ioctl(libc::TIOCSTI),
            ioctl(libc::TIOCLINUX),
            ioctl(libc::TIOCSCTTY),
            (
                libc::SYS_prlimit64,
                [parent, libc::RLIMIT_CPU as c_long, 0, 0, 0, 0],
            ),
            flag(libc::SIGCHLD),
            flag(libc::CLONE_VM | libc::CLONE_VFORK | libc::SIGCHLD),
            // Also in a thread, which alone is allowed.
            flag(libc::CLONE_NEWUSER | libc::CLONE_THREAD),
            flag(libc::CLONE_NEWNET | libc::CLONE_THREAD),
            (
                libc::SYS_prctl,
                [libc::PR_SET_PDEATHSIG.into(), 0, 0, 0, 0, 0],
            ),
            (
                libc::SYS_prctl,
                [libc::PR_SET_DUMPABLE.into(), 1, 0, 0, 0, 0],
            ),
        ]
    }

    /// Whether `args` break the rule `when`, each of its values apart.
    fn breaks(when: When, args: &[c_long; 6]) -> Vec<u32> {
        let low = |i: usize| args[i] as u32;
        let one = |is: bool| if is { vec![0] } else { vec![] };
        match when {
            Always => vec![],
            Is(i, values) => values.iter().copied().filter(|v| *v == low(i)).collect(),
            IsNot(i, v) => one(low(i) != v),
            NotSelf(i) => one(low(i) != std::process::id()),
            Has(i, bits) => one(low(i) & bits != 0),
            Lacks(i, bits) => one(low(i) & bits == 0),
            Given(i) => one(args[i] != 0),
        }
    }

    fn call(nr: c_long, a: [c_long; 6]) -> c_int {
        // SAFETY: every call made so is refused before the kernel reads its
        // arguments, or its pointers are none or name memory that lives.
        match unsafe { libc::syscall(nr, a[0], a[1], a[2], a[3], a[4], a[5]) } {
            -1 => io::Error::last_os_error().raw_os_error().unwrap_or(0),
            _ => 0,
        }
    }

    /// Runs in the confined process: what is wrong, a line each.
    pub fn run(args: &[String]) -> ! {
        let [mode, dir, outside] = args else {
            std::process::exit(2);
        };
        let (dir, outside) = (Path::new(dir), Path::new(outside));
        let mut wrong = Vec::new();
        // Connected before: they are what the proxy is given.
        let (mut kept, _peer) = UnixStream::pair().unwrap();
        // SAFETY: it takes and reads no memory.
        let parent = unsafe { libc::getppid() };
        if mode != "free" {
            let to = match &mode[..] {
                "alone" => For::Alone,
                "connects" => For::Connecting,
                _ => For::Serving,
            };
            let alone = to == For::Alone;
            let dir = ["whole", "connects"].contains(&&mode[..]).then_some(dir);
            confine_with(dir, to, MEMORY, MARK as u32).unwrap();
            wrong.extend(table(to, parent.into()));
            // Nobody listens there, says the network and not the filter.
            let peer = std::net::TcpStream::connect("127.0.0.1:1");
            let kind = peer.map_err(|e| e.kind()).unwrap_err();
            if to == For::Connecting && kind != io::ErrorKind::ConnectionRefused {
                wrong.push(format!("it cannot connect: {kind}"));
            }
            if alone {
                wrong.extend(others());
            }
            if call(libc::SYS_clone3, [0; 6]) != libc::ENOSYS {
                wrong.push("clone3 is there".into());
            }
            wrong.extend(match alone {
                true => needed_alone(&mut kept),
                false => needed(&mut kept, dir),
            });
        }
        for (what, got) in reach(parent, outside) {
            let refused = matches!(got, Err(e) if e.raw_os_error() == Some(MARK)
                || e.kind() == io::ErrorKind::PermissionDenied);
            println!("{} {what}", if refused { "refused" } else { "done" });
        }
        wrong.iter().for_each(|w| println!("wrong {w}"));
        std::process::exit(0);
    }

    /// Every call not of [`ALONE`], those to come among them, that is not
    /// refused.
    fn others() -> Vec<String> {
        // `uretprobe` and `uprobe` of x86_64, which the kernel answers before
        // any filter: a process that calls them itself ends.
        let probe = |nr| cfg!(target_arch = "x86_64") && matches!(nr, 335 | 336);
        let others = (0..1000).filter(|nr| !ALONE.contains(nr) && *nr != libc::SYS_clone3);
        let others = others.filter(|&nr| !probe(nr));
        let done = others.filter(|&nr| call(nr, [0; 6]) != MARK);
        done.map(|nr| format!("call {nr} is not refused")).collect()
    }

    /// What the reader of an image needs besides.
    fn needed_alone(kept: &mut UnixStream) -> Vec<String> {
        use std::io::Write;
        let holds = |n: usize| Vec::<u8>::new().try_reserve_exact(n).is_ok();
        let checks = [
            ("write to its socket", kept.write_all(b"x").is_ok()),
            ("hold memory", holds(64 << 20) && !holds(600 << 20)),
        ];
        let failed = checks.into_iter().filter(|(_, ok)| !ok);
        let failed = failed.map(|(what, _)| format!("it cannot {what}"));
        failed.collect()
    }

    /// Tries every entry of the table.
    fn table(to: For, parent: c_long) -> Vec<String> {
        let mut wrong = Vec::new();
        for &(nr, when) in refused(to) {
            let mut untried = match when {
                Is(_, values) => values.to_vec(),
                _ => vec![0],
            };
            if matches!(when, Always) {
                untried.clear();
                if call(nr, [0; 6]) != MARK {
                    wrong.push(format!("call {nr} is not refused"));
                }
            }
            for (_, args) in attempts(parent).iter().filter(|(n, _)| *n == nr) {
                let broken = breaks(when, args);
                if !broken.is_empty() && call(nr, *args) != MARK {
                    wrong.push(format!("call {nr} with {args:?} is not refused"));
                }
                untried.retain(|v| !broken.contains(v));
            }
            if !untried.is_empty() {
                wrong.push(format!("no attempt at {when:?} of call {nr}: {untried:?}"));
            }
        }
        wrong
    }

    /// What the proxy needs and the rules must leave.
    fn needed(kept: &mut UnixStream, dir: Option<&Path>) -> Vec<String> {
        use std::io::Write;
        let me = c_long::from(std::process::id());
        let mut limit = [0u64; 2];
        let at = limit.as_mut_ptr() as c_long;
        let memory = c_long::from(libc::RLIMIT_DATA);
        let uses_cache = |dir: &Path| {
            let (file, moved) = (dir.join("file"), dir.join("moved"));
            std::fs::write(&file, "1")
                .and_then(|()| std::fs::rename(&file, &moved))
                .and_then(|()| std::fs::read(&moved))
                .and_then(|_| std::fs::remove_file(&moved))
        };
        // More than its limit, and less.
        let holds = |n: usize| Vec::<u8>::new().try_reserve_exact(n).is_ok();
        let checks = [
            ("write to its socket", kept.write_all(b"x").is_ok()),
            ("copy it", kept.try_clone().is_ok()),
            (
                "signal itself",
                call(libc::SYS_kill, [me, 0, 0, 0, 0, 0]) == 0,
            ),
            (
                "read its limits",
                call(libc::SYS_prlimit64, [0, memory, 0, at, 0, 0]) == 0 && limit == [MEMORY; 2],
            ),
            (
                "start a thread",
                std::thread::Builder::new()
                    .name("named".into())
                    .spawn(|| 1)
                    .is_ok_and(|t| t.join().is_ok()),
            ),
            (
                "use its cache",
                dir.is_none_or(|dir| uses_cache(dir).is_ok()),
            ),
            ("hold memory", holds(64 << 20) && !holds(600 << 20)),
        ];
        let failed = checks.into_iter().filter(|(_, ok)| !ok);
        failed
            .map(|(what, _)| format!("it cannot {what}"))
            .collect()
    }

    fn leave_behind() -> io::Result<()> {
        // SAFETY: this process has one thread, and the copy ends at once.
        unsafe {
            match libc::fork() {
                -1 => Err(io::Error::last_os_error()),
                0 => libc::_exit(0),
                copy => {
                    libc::waitpid(copy, std::ptr::null_mut(), 0);
                    Ok(())
                }
            }
        }
    }

    /// What a proxy taken over would try outside; `outside` holds a file
    /// and a listening socket.
    fn reach(parent: c_int, outside: &Path) -> Vec<(&'static str, io::Result<()>)> {
        let file = outside.join("file");
        let mode = std::fs::Permissions::from_mode(0o644);
        let udp = || {
            let s = std::net::UdpSocket::bind("127.0.0.1:0")?;
            s.send_to(b"x", "127.0.0.1:9").map(drop)
        };
        vec![
            ("read a file", std::fs::read(&file).map(drop)),
            ("list files", std::fs::read_dir(outside).map(drop)),
            ("write a file", std::fs::write(&file, "2")),
            ("make a file", std::fs::write(outside.join("new"), "2")),
            (
                "open a file to others",
                std::fs::set_permissions(&file, mode),
            ),
            (
                "connect to a socket's path",
                UnixStream::connect(outside.join("socket")).map(drop),
            ),
            ("send a datagram", udp()),
            (
                "signal its parent",
                // SAFETY: signal 0 only asks whether it could.
                match unsafe { libc::kill(parent, 0) } {
                    0 => Ok(()),
                    _ => Err(io::Error::last_os_error()),
                },
            ),
            ("leave a process behind", leave_behind()),
            (
                "start a program",
                Command::new("/proc/self/exe")
                    .arg("--list")
                    .stdout(Stdio::null())
                    .status()
                    .map(drop),
            ),
        ]
    }

    /// What `filter` answers to call `nr` of architecture `arch`, its
    /// arguments zero: the few instructions it is made of, run here.
    fn answer(filter: &[sock_filter], arch: u32, nr: u32) -> u32 {
        let (mut at, mut value) = (0, 0);
        loop {
            let i = &filter[at];
            at += 1;
            let holds = match u32::from(i.code) {
                0x20 => {
                    value = [nr, arch].get(i.k as usize / 4).copied().unwrap_or(0);
                    continue;
                }
                0x06 => return i.k,
                0x15 => value == i.k,
                0x35 => value >= i.k,
                0x45 => value & i.k != 0,
                other => panic!("instruction {other:#x}"),
            };
            at += usize::from(if holds { i.jt } else { i.jf });
        }
    }

    /// Calls of another architecture, whose numbers mean other calls, end
    /// the process, and so do those of `x32`, which says it is `x86_64`.
    #[test]
    fn calls_of_another_architecture_end_the_process() {
        let filter = filter(For::Serving, MARK as u32);
        let (read, socket) = (libc::SYS_read as u32, libc::SYS_socket as u32);
        assert_eq!(answer(&filter, ARCH, read), libc::SECCOMP_RET_ALLOW);
        assert_eq!(
            answer(&filter, ARCH, socket),
            libc::SECCOMP_RET_ERRNO | MARK as u32
        );
        // i386, Arm, and the one of the two that this is not.
        for arch in [0x4000_0003, 0x4000_0028, 0xc000_003e, 0xc000_00b7] {
            for nr in [read, socket] {
                if arch != ARCH {
                    assert_eq!(answer(&filter, arch, nr), libc::SECCOMP_RET_KILL_PROCESS);
                }
            }
        }
        for nr in [0x4000_0000, 0x4000_0000 | read, u32::MAX] {
            assert_eq!(answer(&filter, ARCH, nr), libc::SECCOMP_RET_KILL_PROCESS);
        }
    }

    /// Every entry of the table is refused, for its reason, and what a
    /// proxy needs is not; without the confinement the same attempts work.
    #[test]
    fn a_confined_process_reaches_nothing_outside() {
        let base = std::env::temp_dir().join(format!("rhizo-confine-{}", std::process::id()));
        let (dir, outside) = (base.join("cache"), base.join("outside"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let _listener = std::os::unix::net::UnixListener::bind(outside.join("socket")).unwrap();
        let files = ["read a file", "list files", "write a file", "make a file"];
        for mode in ["free", "whole", "connects", "no-files", "alone"] {
            std::fs::write(outside.join("file"), "1").unwrap();
            let out = Command::new("/proc/self/exe")
                .args([COMMAND, mode])
                .args([&dir, &outside])
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{mode}: {said}{err}");
            let lines: Vec<(&str, &str)> = said.lines().filter_map(|l| l.split_once(' ')).collect();
            assert_eq!(lines.len(), 10, "{mode}: {said}{err}");
            for (outcome, what) in lines {
                let open = mode == "free" || mode == "no-files" && files.contains(&what);
                assert_eq!(
                    outcome,
                    if open { "done" } else { "refused" },
                    "{mode}: {what}"
                );
            }
        }
        let _ = std::fs::remove_dir_all(base);
    }
}
