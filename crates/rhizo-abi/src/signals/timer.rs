//! The cell's timer, `ITIMER_REAL` (change `add-signals`, design D3): its
//! deadline in `Threads::alarm`, where the scheduler sees it, and its
//! interval in the cell's signal record. When it is due, the kernel posts
//! `SIGALRM` to the cell as a thread's turn starts (design D4).

use super::{Outcome, deliverable, post, read_u64, record, waits};
use crate::{Arch, Context, EINVAL, Kernel, Services, put};
use rhizo_cell::Cell;
use rhizo_cell::signals::{Info, SIGALRM};
use rhizo_cell::space::Frames;
use rhizo_hal::PhysicalMemory;
use rhizo_mm::paging::EntryFormat;

/// `si_code` of a signal the kernel raises.
const SI_KERNEL: i32 = 0x80;
const ITIMER_REAL: u64 = 0;
const NS_PER_US: u64 = 1_000;
const US_PER_S: u64 = 1_000_000;

/// The timer's time left and interval, in nanoseconds: Linux's
/// `struct itimerval` as `getitimer` reads it. A running timer due now
/// shows one microsecond left, as on Linux; a stopped one, nothing.
fn current<S: Services>(cell: &Cell, services: &mut S) -> (u64, u64) {
    let alarm = cell.threads.alarm;
    if alarm == u64::MAX {
        return (0, 0);
    }
    let left = alarm.saturating_sub(services.monotonic_ns()).max(NS_PER_US);
    (left, cell.signals.as_deref().map_or(0, |s| s.interval))
}

/// `struct itimerval` (interval, then value; each `tv_sec`, `tv_usec`) of
/// `(left, interval)` in nanoseconds, microseconds truncated.
fn itimerval((left, interval): (u64, u64)) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, ns) in [interval, left].into_iter().enumerate() {
        let us = ns / NS_PER_US;
        out[i * 16..i * 16 + 8].copy_from_slice(&(us / US_PER_S).to_le_bytes());
        out[i * 16 + 8..i * 16 + 16].copy_from_slice(&(us % US_PER_S).to_le_bytes());
    }
    out
}

/// A `struct timeval` at `addr` in nanoseconds; `EINVAL` for a negative
/// one or microseconds past a second, as on Linux.
fn timeval<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    addr: u64,
) -> Result<u64, i64> {
    let (sec, us) = (read_u64(cx, addr)?, read_u64(cx, addr + 8)?);
    if sec as i64 & i64::MIN != 0 || us >= US_PER_S {
        return Err(-EINVAL);
    }
    Ok(sec
        .saturating_mul(1_000_000_000)
        .saturating_add(us * NS_PER_US))
}

/// `getitimer(which, curr)`: `ITIMER_REAL` only (`EINVAL` otherwise).
pub(crate) fn getitimer<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cell: &Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    which: u64,
    curr: u64,
) -> i64 {
    if which != ITIMER_REAL {
        return -EINVAL;
    }
    let now = current(cell, cx.services);
    put(cx, curr, &itimerval(now))
}

/// `setitimer(which, new, old)`: arms the timer `value` from now, then
/// every `interval` (0: once), or stops it with a zero `value` or a null
/// `new` (as Linux takes it); the old setting goes to `old`. Arming makes
/// the cell's signal record (design D2), and returns [`Outcome::Signal`]
/// so a cell whose threads run on several CPUs looks for its timer.
pub(crate) fn setitimer<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    which: u64,
    new: u64,
    old: u64,
) -> Outcome {
    let result = match which {
        ITIMER_REAL => match (new != 0)
            .then(|| Ok::<_, i64>((timeval(cx, new + 16)?, timeval(cx, new)?)))
            .transpose()
        {
            Ok(new) => set(cell, cx, new.unwrap_or((0, 0)), old),
            Err(e) => e,
        },
        _ => -EINVAL,
    };
    done(cell, result)
}

/// `alarm(seconds)` (x86_64): the timer `seconds` from now, once (0 stops
/// it); returns the seconds the old one had left, rounded to the nearest,
/// and at least 1 if it ran, as Linux's.
pub(crate) fn alarm<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    seconds: u64,
) -> Outcome {
    let (left, _) = current(cell, cx.services);
    let seconds = seconds & u64::from(u32::MAX);
    let result = match set(cell, cx, (seconds * 1_000_000_000, 0), 0) {
        0 => {
            let us = left / NS_PER_US;
            let (s, rest) = (us / US_PER_S, us % US_PER_S);
            (s + u64::from(rest >= US_PER_S / 2 || (s == 0 && rest != 0))) as i64
        }
        e => e,
    };
    done(cell, result)
}

/// Sets the timer to `(value, interval)` nanoseconds, writing the old
/// setting to `old` if not null.
fn set<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    (value, interval): (u64, u64),
    old: u64,
) -> i64 {
    if old != 0 {
        let before = current(cell, cx.services);
        let r = put(cx, old, &itimerval(before));
        if r != 0 {
            return r;
        }
    }
    if value == 0 {
        cell.threads.alarm = u64::MAX;
        if let Some(s) = cell.signals.as_deref_mut() {
            s.interval = 0;
        }
        return 0;
    }
    let s = match record(&mut cell.signals, cx) {
        Ok(s) => s,
        Err(e) => return e,
    };
    s.interval = interval;
    cell.threads.alarm = cx
        .services
        .monotonic_ns()
        .saturating_add(value)
        .min(u64::MAX - 1);
    0
}

fn done(cell: &mut Cell, result: i64) -> Outcome {
    cell.regs_mut().gpr[0] = result as u64;
    if result >= 0 && (cell.threads.alarm != u64::MAX || deliverable(cell)) {
        Outcome::Signal
    } else {
        Outcome::Resume
    }
}

/// Posts `SIGALRM` if the timer is due, and arms it again with its
/// interval, past now (missed periods are skipped, as Linux's timer
/// forwarding does): the waits it ends end (design D6).
pub(crate) fn fire<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
) {
    let (alarm, now) = (cell.threads.alarm, cx.services.monotonic_ns());
    if alarm > now {
        return;
    }
    let interval = cell.signals.as_deref().map_or(0, |s| s.interval);
    cell.threads.alarm = match interval {
        0 => u64::MAX,
        i => alarm
            .saturating_add(i.saturating_mul((now - alarm) / i + 1))
            .min(u64::MAX - 1),
    };
    let info = Info {
        code: SI_KERNEL,
        pid: 0,
        addr: 0,
    };
    if post(cell, cx, SIGALRM, 0, info).is_ok() {
        waits::wake_waiters(cell, cx, arch);
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::{DATA, World};
    use crate::{Arch, Delivered, EINVAL, Outcome};
    use rhizo_cell::signals::SIGALRM;

    // AArch64 numbers, then x86_64's.
    const GETITIMER: u64 = 102;
    const SETITIMER: u64 = 103;
    const ALARM_X86: u64 = 37;
    const MS: u64 = 1_000_000;

    fn words(w: &World, at: u64) -> [u64; 4] {
        let b = w.peek(at, 32);
        core::array::from_fn(|i| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap()))
    }

    fn itimerval(w: &mut World, at: u64, interval_us: u64, value_us: u64) {
        let mut raw = Vec::new();
        for v in [interval_us / 1_000_000, interval_us % 1_000_000] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        for v in [value_us / 1_000_000, value_us % 1_000_000] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        w.poke(at, &raw);
    }

    /// Armed, read back as time left and interval, the old setting
    /// returned; stopped by a zero value; only `ITIMER_REAL`.
    #[test]
    fn itimer_arms_reads_and_stops() {
        let mut w = World::new(Arch::Aarch64);
        w.services.clock = 1_000 * MS;
        itimerval(&mut w, DATA, 250_000, 1_500_000);
        let r = w.call(SETITIMER, &[0, DATA, DATA + 64]);
        assert_eq!(r, (0, Outcome::Signal), "armed: the kernel looks for it");
        assert_eq!(words(&w, DATA + 64), [0; 4], "nothing armed before");
        assert!(w.cell.signals.is_some(), "the record holds the interval");
        w.services.clock += 500 * MS;
        assert_eq!(w.call(GETITIMER, &[0, DATA + 64]).0, 0);
        assert_eq!(words(&w, DATA + 64), [0, 250_000, 1, 0], "1 s left");
        // Due: one microsecond left, never 0 while it runs.
        w.services.clock += 2_000 * MS;
        assert_eq!(w.call(GETITIMER, &[0, DATA + 64]).0, 0);
        assert_eq!(words(&w, DATA + 64), [0, 250_000, 0, 1]);
        itimerval(&mut w, DATA, 0, 0);
        assert_eq!(w.call(SETITIMER, &[0, DATA, DATA + 64]).0, 0);
        assert_eq!(words(&w, DATA + 64)[..2], [0, 250_000], "the old one");
        assert_eq!(w.cell.threads.alarm, u64::MAX, "stopped");
        assert_eq!(w.call(GETITIMER, &[1, DATA + 64]).0, -EINVAL);
        assert_eq!(w.call(SETITIMER, &[2, DATA, 0]).0, -EINVAL);
        // Microseconds past a second.
        w.poke(DATA + 24, &1_000_000u64.to_le_bytes());
        assert_eq!(w.call(SETITIMER, &[0, DATA, 0]).0, -EINVAL);
        assert_eq!(w.cell.threads.alarm, u64::MAX, "unchanged");
        // A null setting stops it, as on Linux.
        itimerval(&mut w, DATA, 0, 10);
        w.call(SETITIMER, &[0, DATA, 0]);
        assert_eq!(w.call(SETITIMER, &[0, 0, 0]).0, 0);
        assert_eq!(w.cell.threads.alarm, u64::MAX);
    }

    /// Due, it posts `SIGALRM` (its default ends the cell) and arms again
    /// with its interval past now, missed periods skipped.
    #[test]
    fn itimer_fires_and_rearms() {
        let mut w = World::new(Arch::Aarch64);
        itimerval(&mut w, DATA, 10_000, 5_000);
        w.call(SETITIMER, &[0, DATA, 0]);
        w.services.clock = 4 * MS;
        assert_eq!(w.deliver(), Delivered::Nothing, "not due yet");
        assert_eq!(w.cell.threads.alarm, 5 * MS);
        w.services.clock = 27 * MS;
        assert_eq!(w.deliver(), Delivered::Ends(SIGALRM));
        assert_eq!(w.cell.threads.alarm, 35 * MS, "5, 15, 25 passed: 35");
        // Once: not armed after.
        itimerval(&mut w, DATA, 0, 1_000);
        w.call(SETITIMER, &[0, DATA, 0]);
        w.services.clock += MS;
        w.deliver();
        assert_eq!(w.cell.threads.alarm, u64::MAX);
    }

    /// `alarm` on x86_64: seconds from now, the old one's seconds left
    /// rounded to the nearest, and 1 rather than 0 while one ran.
    #[test]
    fn alarm_returns_the_seconds_left() {
        let mut w = World::new(Arch::X86_64);
        assert_eq!(w.call(ALARM_X86, &[3]), (0, Outcome::Signal));
        w.services.clock = 1_400 * MS;
        assert_eq!(w.call(ALARM_X86, &[10]).0, 2, "1.6 s left");
        w.services.clock += 9_700 * MS;
        assert_eq!(w.call(ALARM_X86, &[0]), (1, Outcome::Resume), "0.3 s left");
        assert_eq!(w.cell.threads.alarm, u64::MAX, "0 stops it");
        assert_eq!(w.call(ALARM_X86, &[0]).0, 0);
    }
}
