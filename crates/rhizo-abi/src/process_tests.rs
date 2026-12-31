//! Calls that make a process, until the host answers them (design D2 and D3
//! of `add-cell-processes`).

use super::tests::{DATA, World};
use super::*;
use rhizo_cell::signals::{Action, Info, SIG_DFL, SIG_IGN, Signals};

const CLONE: u64 = 56;
const FORK: u64 = 57;
const VFORK: u64 = 58;
const CLONE3: u64 = 435;
const SIGCHLD: u64 = 17;
const VM: u64 = 0x100;
const SIGHAND: u64 = 0x800;
const VFORKS: u64 = 0x4000;
const SETTLS: u64 = 0x8_0000;
const PARENT_SETTID: u64 = 0x10_0000;
const CHILD_CLEARTID: u64 = 0x20_0000;
const CHILD_SETTID: u64 = 0x100_0000;
const CLEAR_SIGHAND: u64 = 1 << 32;
const PC: u64 = 0x40_1234;
const HANDLER: u64 = 0x40_9000;

/// A cell that may make processes.
fn world() -> World {
    let mut w = World::new(Arch::X86_64);
    w.services.forks = Some(Vec::new());
    w.cell.regs_mut().pc = PC;
    w
}

/// What `call` asked for, which must wait.
fn asked(w: &mut World, call: u64, args: &[u64]) -> Fork {
    let before = w.cell.regs().pc;
    let (_, outcome) = w.call(call, args);
    assert_eq!(outcome, Outcome::Block);
    let t = w.cell.threads.current();
    assert_eq!((t.wait, t.regs.pc), (Wait::Reply, before - 2));
    let (tid, fork) = w.services.forks.as_mut().unwrap().pop().unwrap();
    assert_eq!(tid, t.tid);
    assert!(w.abi.replied(&mut w.cell, tid, 9));
    assert_eq!((w.cell.regs().gpr[0], w.cell.regs().pc), (9, before));
    fork
}

fn clone3(w: &mut World, flags: u64, signal: u64, stack: u64, size: u64) {
    let words = [flags, 0, 0x700, 0x600, signal, stack, size, 0x7777];
    w.poke(DATA, &words.map(u64::to_le_bytes).concat());
}

#[test]
fn a_process_is_asked_for_as_its_flags_say() {
    let mut w = world();
    let plain = Fork {
        exit_signal: 17,
        sp: 0,
        tls: None,
        parent_tid: None,
        child_tid: None,
        clear_tid: 0,
        vfork: false,
        default_signals: false,
    };
    let vfork = Fork {
        vfork: true,
        ..plain
    };
    assert_eq!(asked(&mut w, FORK, &[]), plain);
    assert_eq!(asked(&mut w, VFORK, &[]), vfork);
    assert_eq!(asked(&mut w, CLONE, &[SIGCHLD, 0, 1, 2, 3]), plain);
    // glibc's `fork`, and a signal other than `SIGCHLD`, or none.
    let flags = CHILD_SETTID | CHILD_CLEARTID | PARENT_SETTID;
    for exit_signal in [17, 0, 64] {
        let args = [flags | u64::from(exit_signal), 0, 0x600, 0x700, 0];
        let glibc = Fork {
            exit_signal,
            parent_tid: Some(0x600),
            child_tid: Some(0x700),
            clear_tid: 0x700,
            ..plain
        };
        assert_eq!(asked(&mut w, CLONE, &args), glibc);
    }
    // CPython's `vfork`, and glibc's `posix_spawn`.
    let args = [VM | VFORKS | SIGCHLD, 0x5000, 0, 0, 0];
    assert_eq!(
        asked(&mut w, CLONE, &args),
        Fork {
            sp: 0x5000,
            ..vfork
        }
    );
    clone3(
        &mut w,
        VM | VFORKS | CLEAR_SIGHAND | SETTLS,
        SIGCHLD,
        0x5000,
        0x800,
    );
    let spawn = Fork {
        sp: 0x5800,
        tls: Some(0x7777),
        default_signals: true,
        ..vfork
    };
    assert_eq!(asked(&mut w, CLONE3, &[DATA, 88]), spawn);
}

#[test]
fn processes_it_cannot_make_are_refused() {
    let mut w = world();
    let refused = |w: &mut World, flags: u64| {
        let (result, outcome) = w.call(CLONE, &[flags, 0, 0, 0, u64::MAX]);
        assert_eq!(outcome, Outcome::Resume);
        assert_eq!(w.services.forks.as_ref().map(Vec::len), Some(0));
        result
    };
    // One that shares its parent's memory: a library then does without.
    assert_eq!(refused(&mut w, VM | SIGCHLD), -ENOSYS);
    assert_eq!(refused(&mut w, VM | SIGHAND | SIGCHLD), -ENOSYS);
    // `CLONE_FS`, `_FILES`, `_SIGHAND`, `_PIDFD`, `_PTRACE`, `_PARENT`,
    // `_NEWNS`, `_SYSVSEM`, `_UNTRACED`, `_NEWCGROUP` to `_NEWNET`, `_IO`.
    for bit in [
        9, 10, 11, 12, 13, 15, 17, 18, 23, 25, 26, 27, 28, 29, 30, 31,
    ] {
        assert_eq!(refused(&mut w, 1 << bit | SIGCHLD), -EINVAL, "{bit}");
        let vfork = VM | VFORKS | 1 << bit | SIGCHLD;
        assert_eq!(refused(&mut w, vfork), -EINVAL, "{bit}");
    }
    assert_eq!(refused(&mut w, 65), -EINVAL, "the exit signal");
    assert_eq!(refused(&mut w, SETTLS | SIGCHLD), -EPERM);
    clone3(&mut w, 0, 65, 0, 0);
    assert_eq!(w.call(CLONE3, &[DATA, 64]).0, -EINVAL);
    clone3(&mut w, 0, SIGCHLD, 0, 0);
    w.poke(DATA + 64, &7u64.to_le_bytes());
    assert_eq!(w.call(CLONE3, &[DATA, 88]).0, -EINVAL, "`set_tid`");
}

#[test]
fn a_cell_that_makes_no_process_has_no_such_call() {
    let mut w = World::new(Arch::X86_64);
    clone3(&mut w, 0, SIGCHLD, 0, 0);
    for (call, args) in [
        (FORK, [0, 0]),
        (VFORK, [0, 0]),
        (CLONE, [SIGCHLD, 0]),
        (CLONE, [VM | VFORKS | SIGCHLD, 0]),
        (CLONE, [1 << 17 | SIGCHLD, 0]),
        (CLONE3, [DATA, 64]),
    ] {
        assert_eq!(w.call(call, &args), (-ENOSYS, Outcome::Resume));
    }
}

/// The copy is a process of the thread that asked alone.
#[test]
fn a_process_starts_with_one_thread() {
    let mut w = world();
    let me = w.cell.threads.current().tid;
    let regs = *w.cell.regs();
    let other = w.cell.threads.spawn(regs, 0x100).unwrap();
    let mut signals = Signals::boxed();
    let caught = Action {
        handler: HANDLER,
        ..Default::default()
    };
    let ignored = Action {
        handler: SIG_IGN,
        ..Default::default()
    };
    signals.set_action(10, caught);
    signals.set_action(12, ignored);
    for tid in [me, other] {
        let t = signals.thread_mut(tid);
        (t.mask, t.stack.sp) = (1 << 9 | u64::from(tid), 0x9000 + u64::from(tid));
        signals.post(10, tid, Info::default()).unwrap();
        signals.post(40, tid, Info::default()).unwrap();
    }
    signals.post(10, 0, Info::default()).unwrap();
    signals.interval = 7;
    w.cell.signals = Some(signals);
    w.cell.threads.alarm = 1_000;
    let args = [SETTLS | CHILD_CLEARTID | SIGCHLD, 0x5000, 0, 0x700, 0x7777];
    assert_eq!(w.call(CLONE, &args).1, Outcome::Block);
    let fork = w.services.forks.as_mut().unwrap().pop().unwrap().1;
    // The other runs when the host makes the copy.
    assert!(w.cell.threads.make_current(other));
    let source = w.cell.clone();

    for default_signals in [false, true] {
        let mut child = source.clone();
        let fork = Fork {
            default_signals,
            ..fork
        };
        assert!(w.abi.starts_as(&mut child, me, 30, &fork));
        assert_eq!((child.pid, child.threads.len()), (30, 1));
        let t = child.threads.current();
        assert_eq!((t.tid, t.wait, t.clear_tid), (30, Wait::Ready, 0x700));
        let r = &t.regs;
        assert_eq!((r.gpr[0], r.pc, r.sp, r.tls), (0, PC, 0x5000, 0x7777));
        assert_eq!(child.threads.next_tid(), 31);
        assert_eq!(child.threads.alarm, u64::MAX);
        let s = child.signals.as_deref().unwrap();
        assert_eq!((s.pending_for(30), s.queued.len(), s.interval), (0, 0, 0));
        assert_eq!(s.threads.len(), 1);
        let t = s.thread(30).unwrap();
        assert_eq!(
            (t.mask, t.stack.sp),
            (1 << 9 | u64::from(me), 0x9000 + u64::from(me))
        );
        let handler = if default_signals { SIG_DFL } else { HANDLER };
        assert_eq!(s.action(10).handler, handler);
        assert_eq!(s.action(12).handler, SIG_IGN);
    }
    assert_eq!(w.cell, source, "its parent is as it was");
    let mut child = source;
    assert!(!w.abi.starts_as(&mut child, other, 30, &fork));
}
