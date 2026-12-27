//! Calls that ask about the system or the time, or wait for it.

use super::*;

/// `sysinfo`, as the cell sees itself (design D1 of
/// `close-cross-cell-leaks`): uptime; its memory limit as the total and
/// what it leaves as free; its threads as the processes; no swap, no load.
/// Nothing in it depends on other cells.
pub(super) fn sysinfo<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> i64 {
    let (used, limit) = cx.frames.metered().unwrap_or((0, u64::MAX));
    let total = cx.services.memory().min(limit.saturating_mul(FRAME_SIZE));
    let free = total.saturating_sub(used * FRAME_SIZE);
    let procs = cell.threads.len().min(u16::MAX as usize) as u16;
    let mut info = [0u8; 112];
    let uptime = cx.services.monotonic_ns() / 1_000_000_000;
    info[..8].copy_from_slice(&uptime.to_le_bytes());
    info[32..40].copy_from_slice(&total.to_le_bytes());
    info[40..48].copy_from_slice(&free.to_le_bytes());
    info[80..82].copy_from_slice(&procs.to_le_bytes());
    info[104..108].copy_from_slice(&1u32.to_le_bytes()); // mem_unit
    put(cx, addr, &info)
}

pub(super) fn uname<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    addr: u64,
) -> i64 {
    // struct utsname: six 65-byte NUL-terminated fields.
    let fields: [&[u8]; 6] = [
        b"Linux",
        b"rhizo",
        b"6.1.0-rhizo",
        b"rhizo",
        arch.machine(),
        b"(none)",
    ];
    let mut buf = [0u8; 6 * 65];
    for (i, f) in fields.iter().enumerate() {
        buf[i * 65..i * 65 + f.len()].copy_from_slice(f);
    }
    put(cx, addr, &buf)
}

pub(super) fn clock_gettime<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    clock: u64,
    addr: u64,
) -> i64 {
    let ns = match clock {
        0 | 5 => cx.services.realtime_ns(), // REALTIME, REALTIME_COARSE
        1 | 4 | 6 | 7 => cx.services.monotonic_ns(), // MONOTONIC, _RAW, _COARSE, BOOTTIME
        _ => return -EINVAL,
    };
    let mut ts = [0u8; 16];
    ts[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    ts[8..].copy_from_slice(&(ns % 1_000_000_000).to_le_bytes());
    put(cx, addr, &ts)
}

/// `time` (x86_64): whole seconds since the epoch, also stored at `addr`
/// unless it is null.
pub(super) fn time<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> i64 {
    let now = (cx.services.realtime_ns() / 1_000_000_000) as i64;
    if addr != 0 && cx.write(addr, &now.to_le_bytes()).is_err() {
        return -EFAULT;
    }
    now
}

/// `gettimeofday`: the time since the epoch as a `timeval` at `tv`, and an
/// empty `timezone` at `tz` (each unless null).
pub(super) fn gettimeofday<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    tv: u64,
    tz: u64,
) -> i64 {
    let ns = cx.services.realtime_ns();
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    out[8..].copy_from_slice(&(ns % 1_000_000_000 / 1000).to_le_bytes());
    match (tv, tz) {
        (0, _) => {}
        _ if put(cx, tv, &out) != 0 => return -EFAULT,
        _ => {}
    }
    if tz != 0 { put(cx, tz, &[0; 8]) } else { 0 }
}

/// `clock_getres`: every clock `clock_gettime` reads counts nanoseconds.
pub(super) fn clock_getres<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    clock: u64,
    addr: u64,
) -> i64 {
    match clock {
        0 | 1 | 4..=7 if addr == 0 => 0,
        0 | 1 | 4..=7 => put(cx, addr, &[0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]),
        _ => -EINVAL,
    }
}

/// `capget`: a cell holds no capabilities (nothing outside it to be
/// privileged over). Versions 1 to 3 of the header are understood; another
/// is answered with version 3, as Linux does.
pub(super) fn capget<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    header: u64,
    data: u64,
) -> i64 {
    const V1: u32 = 0x1998_0330;
    const V3: u32 = 0x2008_0522;
    let mut head = [0u8; 8];
    if cx.read(header, &mut head).is_err() {
        return -EFAULT;
    }
    let sets = match u32::from_le_bytes([head[0], head[1], head[2], head[3]]) {
        V1 => 1,
        0x2007_1026 | V3 => 2,
        _ => {
            return match put(cx, header, &V3.to_le_bytes()) {
                0 if data == 0 => 0,
                0 => -EINVAL,
                e => e,
            };
        }
    };
    // Each set: effective, permitted, inheritable (32 bits each).
    if data == 0 {
        0
    } else {
        put(cx, data, &[0; 24][..12 * sets])
    }
}

/// `prctl`: a thread may name itself (the name is not kept: nothing reads
/// it back but `PR_GET_NAME`, which finds it empty); any other option is
/// unknown (`EINVAL`).
pub(super) fn prctl<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    option: u64,
    arg: u64,
) -> i64 {
    const PR_SET_NAME: u64 = 15;
    const PR_GET_NAME: u64 = 16;
    match option {
        PR_SET_NAME => 0,
        PR_GET_NAME => put(cx, arg, &[0; 16]),
        _ => -EINVAL,
    }
}

/// `sched_getparam` (with `param`) and `sched_getscheduler` of thread
/// `pid` (0: the caller): every thread has the normal policy
/// (`SCHED_OTHER`, 0) and priority 0.
pub(super) fn sched_policy<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    pid: u64,
    param: Option<u64>,
) -> i64 {
    let known =
        |id: u64| id == u64::from(cell.pid) || cell.threads.iter().any(|t| u64::from(t.tid) == id);
    match param {
        _ if (pid as i64) < 0 => -EINVAL,
        _ if pid != 0 && !known(pid) => -ESRCH,
        Some(addr) => put(cx, addr, &[0; 4]),
        None => 0,
    }
}

/// Monotonic deadline of a sleep on `clock` for the `timespec` at `addr`
/// (relative, or absolute with `TIMER_ABSTIME` in `flags`).
pub(super) fn sleep_until<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    clock: u64,
    flags: u64,
    addr: u64,
) -> Result<u64, i64> {
    const TIMER_ABSTIME: u64 = 1;
    let value = timespec_ns(cx, addr)?;
    let now = cx.services.monotonic_ns();
    let realtime = match clock {
        0 => true,      // CLOCK_REALTIME
        1 | 7 => false, // CLOCK_MONOTONIC, CLOCK_BOOTTIME
        _ => return Err(-EINVAL),
    };
    Ok(if flags & TIMER_ABSTIME == 0 {
        now.saturating_add(value)
    } else if realtime {
        now.saturating_add(value.saturating_sub(cx.services.realtime_ns()))
    } else {
        value
    })
}

/// The `timespec` at `addr` in nanoseconds: `-EFAULT` if unmapped,
/// `-EINVAL` if negative or with nanoseconds out of range.
pub(super) fn timespec_ns<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> Result<u64, i64> {
    let mut ts = [0u8; 16];
    cx.read(addr, &mut ts).map_err(|_| -EFAULT)?;
    let sec = i64::from_le_bytes(ts[..8].try_into().unwrap_or_default());
    let nsec = i64::from_le_bytes(ts[8..].try_into().unwrap_or_default());
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return Err(-EINVAL);
    }
    Ok((sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(nsec as u64))
}

/// Deadline of a `select`/`pselect6` with no descriptors: its timeout is a
/// `timeval` (microseconds, `select`) or a `timespec` (`pselect6`). A null
/// timeout would wait forever for nothing, which no caller means.
pub(super) fn select_sleep<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
    micros: bool,
) -> Result<u64, i64> {
    if addr == 0 {
        return Err(-EINVAL);
    }
    let mut t = [0u8; 16];
    cx.read(addr, &mut t).map_err(|_| -EFAULT)?;
    let sec = i64::from_le_bytes(t[..8].try_into().unwrap_or_default());
    let frac = i64::from_le_bytes(t[8..].try_into().unwrap_or_default());
    let limit = if micros { 1_000_000 } else { 1_000_000_000 };
    if sec < 0 || !(0..limit).contains(&frac) {
        return Err(-EINVAL);
    }
    let ns = (sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(frac as u64 * (1_000_000_000 / limit as u64));
    Ok(cx.services.monotonic_ns().saturating_add(ns))
}

/// `getrlimit`/`prlimit64` (no new limit is taken): an 8 MiB stack, and the
/// cell's quotas (spec `isolation`) as CPU seconds, address space and
/// files; everything else unlimited.
pub(super) fn rlimit<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    quota: &Quota,
    resource: u64,
    old: u64,
) -> i64 {
    const INFINITY: u64 = u64::MAX;
    let cpu_s = match quota.cpu_ns {
        INFINITY => INFINITY,
        ns => ns.div_ceil(1_000_000_000),
    };
    let (cur, max) = match resource {
        0 => (cpu_s, cpu_s),                               // RLIMIT_CPU
        3 => (STACK_LIMIT, INFINITY),                      // RLIMIT_STACK
        7 => (quota.files() as u64, quota.files() as u64), // RLIMIT_NOFILE
        9 => (quota.memory, quota.memory),                 // RLIMIT_AS
        _ if resource <= 15 => (INFINITY, INFINITY),
        _ => return -EINVAL,
    };
    if old == 0 {
        return 0;
    }
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&cur.to_le_bytes());
    out[8..].copy_from_slice(&max.to_le_bytes());
    put(cx, old, &out)
}

pub(super) fn arch_prctl<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    code: u64,
    addr: u64,
) -> i64 {
    const ARCH_SET_FS: u64 = 0x1002;
    const ARCH_GET_FS: u64 = 0x1003;
    match code {
        // A kernel or non-canonical base would fault when loaded into the
        // FS base, in the kernel (as on Linux: `EPERM`).
        ARCH_SET_FS if addr >= USER_END => -EPERM,
        ARCH_SET_FS => {
            cell.regs_mut().tls = addr;
            0
        }
        ARCH_GET_FS => put(cx, addr, &cell.regs().tls.to_le_bytes()),
        _ => -EINVAL,
    }
}
