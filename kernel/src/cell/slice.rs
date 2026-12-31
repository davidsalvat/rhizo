//! One time slice of a cell on one CPU: its threads switching inside
//! the slice, their system calls, and the CPU quota.

use super::*;
use rhizo_cell::rests::Rests;

/// Runs the system call of `live`'s current thread, whose FP/SIMD state is
/// in this CPU's registers when `fp_in_cpu`, through the TLB of `gang` when
/// other CPUs may run the cell's code. Returns what the thread does next
/// and whether the cell's translations shrank. Inlined: it is the hot path
/// of `run_slice`, as it was before it was shared with gangs.
#[inline(always)]
pub(super) fn syscall(
    live: &mut Live,
    pt: PageTable<Format>,
    fp_in_cpu: bool,
    gang: Option<(&Gang, usize)>,
) -> (Outcome, bool) {
    let tid = live.cell.threads.current().tid;
    let mut deadline = live.take_deadline(tid);
    let mut services = KernelServices {
        capture: live.output.as_mut(),
        echo: live.echo,
        rare: &mut live.rare,
        fp_in_cpu,
        waited: false,
    };
    let (mut tlb, mut pager_tlb) = (CellTlb::new(gang), CellTlb::new(gang));
    let t0 = prof::syscall_start();
    // Lock order: the cell's (when shared), `SHARING`, then the sockets.
    let outcome = sharing(live.shares, || {
        let _call = cost::syscall(&live.cell);
        let mut sockets = CallNet::default();
        // Compiled for each kind of files, so that nothing in it asks which.
        macro_rules! call_on {
            ($files:expr) => {{
                let mut cx: Context<_, _, _, _, (_, _, _, _, _)> = Context {
                    pt,
                    mem: &mut DirectMap,
                    tlb: &mut tlb,
                    frames: &mut cell_frames(&live.frames),
                    services: &mut services,
                    fs: $files,
                    net: &mut sockets,
                    deadline,
                    pager: &mut CellPager(&mut live.demand, &mut pager_tlb, &live.frames),
                    pages: &mut KernelPages,
                };
                let outcome = live.abi.handle(&mut live.cell, &mut cx);
                deadline = cx.deadline;
                outcome
            }};
        }
        let outcome = match &mut live.fs {
            CellFiles::One(fs) => call_on!(fs),
            CellFiles::Crew(process) => apart(|| {
                let outcome = call_on!(&mut **process);
                wake_others(process, services.rare.crew.as_ref());
                outcome
            }),
        };
        let waits = |cell: &Cell| matches!(cell.threads.current().wait, Wait::Io { .. });
        if let Some(state) = sockets.0.as_mut() {
            let (net, changes) = state;
            // A call that waits on descriptors joins the wait queues of the
            // sockets it looked at (design D1 of `add-socket-wait-queues`),
            // under the lock it looked at them with.
            if net.end_call(|| waits(&live.cell).then_some(live.cell.id)) {
                WOKEN.store(true, Ordering::Release);
            }
            if prof::on() && net.changes() != *changes {
                prof::net_changed(now_ns());
            }
            // Handles: what the call received, gave back or left for
            // another cell (design D9, D10 and D22 of `add-cell-hierarchy`).
            if net.has_after() {
                let crew = services.rare.crew.as_ref();
                let party = crew.map_or(live.cell.id, |crew| crew.lead());
                if net.take_after(party) {
                    after_handles(&mut live.cell, party, &live.frames, state);
                }
            }
        }
        if prof::on() && core::mem::take(&mut live.io_woken) && waits(&live.cell) {
            prof::add(Count::IoWasted, 1);
        }
        outcome
    });
    prof::syscall_end(t0);
    // Only a call that blocked can have started a wait.
    if matches!(outcome, Outcome::Block) {
        // The wait a wake-up of the host's is kept for.
        if live.host_wake {
            live.keep_host_wake();
        }
        // A call waiting on descriptors keeps its deadline for when it is
        // made again (design D3 of `add-sockets-and-poll`).
        if let Wait::Io { until: Some(_) } = live.cell.threads.current().wait
            && let Some(at) = deadline
        {
            live.deadlines.push((tid, at));
        }
    }
    (outcome, tlb.shrank || pager_tlb.shrank)
}

/// `f`, out of the way of calls that have nothing to do with it.
#[cold]
#[inline(never)]
fn apart<R>(f: impl FnOnce() -> R) -> R {
    f()
}

/// Goes on with the call of `live` cut half way, in place of its thread
/// (design D4 of `bound-long-calls`).
#[cold]
#[inline(never)]
fn go_on(live: &mut Live) -> Outcome {
    live.abi.go_on(&mut live.cell);
    let pt = PageTable::<Format>::from_root(live.cell.root);
    let (outcome, _) = syscall(live, pt, false, None);
    live.clean = 0; // the cell's tables may not be loaded here
    outcome
}

/// Lets the program `live` loaded take the place of its own
/// ([`Outcome::Replace`], design D4 of `add-cell-processes`), and gives the
/// old address space back. The cell has one thread and this CPU alone: no
/// other enters its tables before they are gone. Returns what the thread
/// does next: the call may still fail, with the old program as it was.
#[cold]
#[inline(never)]
fn replace(live: &mut Live) -> Outcome {
    assert_eq!(live.cell.threads.len(), 1, "threads of the old program");
    // The registers may hold the old program's FP/SIMD state: from here on
    // they are nobody's, and it is in memory if the call fails.
    sync_fp(live, true);
    let old = live.cell.root;
    live.abi.let_replace();
    let outcome = go_on(live); // no CPU's TLB is clean after it
    if live.cell.root == old {
        return outcome;
    }
    user::release_user(old, live.tag);
    // What was to come on demand was the old program's.
    if let Some(lazy) = live.demand.lazy.as_mut() {
        lazy.unmapped(&live.frames, 0, rhizo_cell::USER_END);
    }
    live.demand = OnDemand::default();
    sharing(live.shares, || {
        space::destroy(
            PageTable::<Format>::from_root(old),
            &mut DirectMap,
            &mut cell_frames(&live.frames),
        )
    });
    outcome
}

/// Whether calls of `live`'s threads woke threads of their own cell waiting
/// on descriptors (two threads talking over loopback, design D5 of
/// `add-cell-hierarchy`): then they are woken here, to run in this slice,
/// instead of the cell going through the scheduler, which would wake them
/// all the same. Asked only when no thread of the cell can run.
fn woke_itself(live: &mut Live) -> bool {
    if !WOKEN.load(Ordering::Acquire) {
        return false;
    }
    let id = live.cell.id;
    let Some(input) = NET.with(|net| net.take_woken(id).then(|| net.has_input())) else {
        return false;
    };
    // Input it sent itself through a handle on itself (task 2.5 of
    // `add-cell-hierarchy`).
    if input {
        take_input(live);
    }
    live.cell.threads.wake_io()
}

impl Live {
    /// A [`Host::wake`] came before any thread waited with a deadline: the
    /// first wait with one ends at once (design D5 of
    /// `add-socket-wait-queues`).
    #[cold]
    #[inline(never)]
    fn keep_host_wake(&mut self) {
        if self.cell.threads.wake_at().is_some() {
            self.host_wake = false;
            self.expire_timers();
        }
    }
}

/// How often the cells of a domain may lock the bus (design D3 of
/// `trap-bus-locks`).
const LOCK_NS: u64 = 1_000_000;

static RESTS: Global<Rests> = Global::new(Rests::new());

/// The rests of threads that locked the bus too often.
#[cfg(feature = "ktest")]
pub static RESTED: AtomicU64 = AtomicU64::new(0);

/// Whether thread `tid` of `cell`, which has just locked the bus, rests.
#[cold]
#[inline(never)]
pub(super) fn rests(cell: &mut Cell, tid: u32, now: u64) -> bool {
    let until = RESTS.with(|r| r.next(cell.domain, cell.id, now, LOCK_NS));
    if let Some(until) = until {
        #[cfg(feature = "ktest")]
        RESTED.fetch_add(1, Ordering::Relaxed);
        cell.threads.rest(tid, until);
    }
    until.is_some()
}

/// Runs `live`'s threads on `cpu` until the cell ends, yields, has no
/// thread that can run, or is preempted, and gives it back. With `share`
/// (several CPUs, not stepping), a cell with several threads runs as a
/// [`Gang`] instead, which other CPUs may join.
pub(super) fn run_slice(
    shared: &Global<Shared>,
    cpu: usize,
    mut live: Box<Live>,
    now: u64,
    share: bool,
) {
    barrier::before(cpu, live.cell.domain);
    if live.parked.is_some() {
        match park::unpark_to_run(&mut live) {
            park::Unparked::Refused => {
                let mut back = match signals::kept_end(&live) {
                    Some(ending) => Back::End(ending),
                    None => {
                        park::refused(&mut live);
                        Back::Parked
                    }
                };
                // Its try is its own time.
                if live.cell.quota.cpu_ns != u64::MAX {
                    back = check_cpu_quota(&mut live, cpu, back);
                }
                give_back(shared, cpu, live, back);
                return;
            }
            park::Unparked::Kept => {
                signals::post_kept(&mut live);
            }
            park::Unparked::Back => {}
        }
    }
    if share && live.cell.threads.len() > 1 {
        start_gang(shared, cpu, live, false);
        return;
    }
    if !live.cell.threads.next(now) {
        // Nothing due yet after all.
        let back = match live.cell.quota.cpu_ns {
            u64::MAX => Back::File,
            _ => check_cpu_quota(&mut live, cpu, Back::File),
        };
        give_back(shared, cpu, live, back);
        return;
    }
    live.cpus |= 1 << cpu;
    live.cell.ran = true;
    let mut pt = PageTable::<Format>::from_root(live.cell.root);
    // Ticks seen in this slice: the first may have been pending since
    // before the cell was picked, so a cell is preempted at the second,
    // and always makes progress (design D4).
    let mut ticks = 0;
    // The thread running, and whether this CPU's FP/SIMD registers hold its
    // state (design D1 of `lazy-fp-switch`).
    let mut key;
    let mut fp_mine = false;
    // `CPUID` faults for a cell whose CPU profile hides features (design
    // D3 of `add-cpu-profile`).
    user::cpu_view(|| live.cell.cpu.hides());
    // Each thread that runs in the slice (design D2 of `add-threads`).
    let back = 'thread: loop {
        // Its thread is the current one, and runs none of its code before
        // the end of its call (design D4 of `bound-long-calls`).
        if live.cell.threads.open != 0 {
            let mut outcome = go_on(&mut live);
            if let Outcome::Replace = outcome {
                outcome = replace(&mut live);
                pt = PageTable::from_root(live.cell.root);
            }
            key = fp_key(live.cell.id, live.cell.threads.current().tid);
            match outcome {
                Outcome::Yield => break 'thread Back::Requeue,
                // Its call came to wait for a disk.
                Outcome::Block if live.hold || !live.cell.threads.next(now_ns()) => {
                    break 'thread Back::File;
                }
                Outcome::Exit(status) => break 'thread Back::End(Ending::Exit(status)),
                Outcome::Signaled(sig) => break 'thread signaled(sig),
                _ => continue 'thread,
            }
        }
        key = fp_key(live.cell.id, live.cell.threads.current().tid);
        // Signals the thread can take, before its code runs (design D4 of
        // `add-signals`): at its turn, after a call that made one
        // deliverable, and at a timer interrupt.
        // An armed timer makes the record. Only a due timer brings a turn to
        // a thread that waits: it fires, and a thread it woke runs; with
        // none, the cell goes back, its code not run (design D4).
        if live.cell.signals.is_some() {
            if !live.cell.threads.current().wait.is_ready() {
                let none = fp_key(live.cell.id, 0);
                signals::fire_timer(&mut live, None, none);
                live.cell.threads.next(now_ns());
                if live.cell.threads.current().wait.is_ready() {
                    continue 'thread;
                }
                break 'thread Back::File;
            }
            if let Some(sig) = signals::deliver(&mut live, None, key) {
                break 'thread signaled(sig);
            }
        }
        fp_mine = fp_enter(key, live.cell.regs());
        loop {
            let flush = live.clean & (1 << cpu) == 0;
            #[cfg(feature = "ktest")]
            check_holder(cpu, live.tag, live.cell.id, flush);
            let trap = {
                let _p = cost::scope(Part::Cell);
                user::enter_user(live.cell.root, live.tag, flush, live.cell.regs_mut())
            };
            live.clean |= flushed_on(cpu);
            match trap {
                Trap::Syscall => {
                    let (outcome, shrank) = syscall(&mut live, pt, fp_mine, None);
                    if shrank {
                        live.clean = flushed_by_kernel_on(cpu);
                    }
                    match outcome {
                        // A new thread: other CPUs may run it (design D2 of
                        // `add-parallel-threads`).
                        Outcome::Resume if share && live.cell.threads.len() > 1 => {
                            break 'thread Back::Share;
                        }
                        Outcome::Resume => continue,
                        Outcome::Signal => continue 'thread,
                        Outcome::Yield => break 'thread Back::Requeue,
                        Outcome::Replace => {
                            replace(&mut live);
                            pt = PageTable::from_root(live.cell.root);
                            fp_mine = false;
                            continue 'thread;
                        }
                        Outcome::Block => {
                            // Its FP/SIMD state goes to memory (the
                            // registers stay its until another thread
                            // needs them).
                            if fp_mine {
                                fp_save_thread(&mut live, key);
                                fp_mine = false;
                            }
                            // Another thread of the cell runs at once, in
                            // this slice, without changing address space;
                            // not while the host waits for the cell to
                            // pause, which it sees only between slices
                            // (change `fix-warm-wait-race`).
                            if !live.hold
                                && (live.cell.threads.next(now_ns())
                                    || (woke_itself(&mut live) && live.cell.threads.next(now_ns())))
                            {
                                continue 'thread;
                            }
                            break 'thread Back::File;
                        }
                        Outcome::Exit(status) => break 'thread Back::End(Ending::Exit(status)),
                        Outcome::Signaled(sig) => {
                            break 'thread signaled(sig);
                        }
                    }
                }
                Trap::FpUnavailable => {
                    fp_first_use(key, live.cell.regs_mut());
                    fp_mine = true;
                    continue;
                }
                Trap::Interrupt => {
                    if cost::timer_sampling() {
                        cost::sample(live.cell.id, live.cell.regs().pc);
                    }
                    prof::add(Count::Interrupts, 1);
                    #[cfg(feature = "ktest")]
                    if live.cell.threads.alarm <= now_ns() {
                        prof::add(Count::DueTicks, 1);
                    }
                    ticks += 1;
                    // The end of its slice, or the host waits for it, or
                    // the disk does, or a walk stops it.
                    if ticks < cost::ticks_per_slice()
                        && !claimed(live.cell.id)
                        && !volumes::cuts_slice(cpu, now)
                        && !told_to_leave(cpu, live.cell.id)
                    {
                        if live.cell.signals.is_some() {
                            continue 'thread;
                        }
                        continue;
                    }
                    break 'thread Back::Requeue;
                }
                Trap::Sample => {
                    cost::sample(live.cell.id, live.cell.regs().pc);
                    continue;
                }
                Trap::Fault(fault)
                    if fault.missing_page().is_some_and(|addr| {
                        live.demand.lazy.as_mut().is_some_and(|l| {
                            let _p = cost::scope(Part::Fault);
                            l.page_in(&pt, &live.frames, addr)
                        })
                    }) =>
                {
                    prof::add(Count::LazyFaults, 1);
                    if live.demand.lazy.as_ref().is_some_and(|l| l.left == 0) {
                        live.demand.lazy = None; // fully restored: drop the snapshot
                    }
                    continue;
                }
                Trap::Fault(fault)
                    if fault
                        .missing_page()
                        .is_some_and(|addr| grow_live(&live, &pt, None, addr)) =>
                {
                    live.clean = flushed_by_kernel_on(cpu);
                    continue;
                }
                Trap::Fault(fault)
                    if fault.write_denied().is_some_and(|addr| {
                        sharing(live.shares, || {
                            resolve_write(&pt, &mut CellTlb::new(None), &live.frames, addr)
                        })
                    }) =>
                {
                    prof::add(Count::CowFaults, 1);
                    live.clean = flushed_by_kernel_on(cpu);
                    continue;
                }
                Trap::Fault(fault)
                    if {
                        let cpu = live.cell.cpu;
                        fault.emulate(
                            live.cell.regs_mut(),
                            || seen(cpu),
                            |pc| instruction(&pt, pc),
                        )
                    } =>
                {
                    if fault.rests() {
                        let tid = live.cell.threads.current().tid;
                        if rests(&mut live.cell, tid, now_ns()) {
                            break 'thread Back::File;
                        }
                    }
                    continue;
                }
                Trap::Fault(fault) => {
                    if wx_fault(&mut live, &pt, cpu, &fault) {
                        continue;
                    }
                    if live.cell.signals.is_some() && signals::fault(&mut live, None, key, &fault) {
                        // Its handler runs after the rest.
                        let tid = live.cell.threads.current().tid;
                        if fault.rests() && rests(&mut live.cell, tid, now_ns()) {
                            fp_mine = false;
                            break 'thread Back::File;
                        }
                        continue 'thread;
                    }
                    if last_try(&mut live, &pt, None, &fault) {
                        live.clean = flushed_by_kernel_on(cpu);
                        continue;
                    }
                    let mut services = KernelServices {
                        capture: live.output.as_mut(),
                        echo: live.echo,
                        rare: &mut live.rare,
                        fp_in_cpu: false,
                        waited: false,
                    };
                    fault.report(&mut services, live.cell.id);
                    break 'thread Back::End(Ending::Fault);
                }
            }
        }
    };
    // CPU time counts for the whole slice, its calls included; a cell past
    // its quota ends at the end of the slice that used it up (design D2 of
    // `add-cell-quotas`). A cell that goes on as a gang is still in its
    // slice: this CPU counts it all as it leaves the gang.
    let back = if live.cell.quota.cpu_ns == u64::MAX || matches!(back, Back::Share) {
        back
    } else {
        check_cpu_quota(&mut live, cpu, back)
    };
    if let Back::Share = back {
        // Every thread's FP/SIMD state goes to memory: another CPU may run
        // it next.
        sync_fp(&mut live, true);
        start_gang(shared, cpu, live, true);
        return;
    }
    // An ended cell's state is moot: `end` lets go of it.
    let ended = matches!(back, Back::End(_));
    if !ended && crate::smp::count() > 1 {
        // Another CPU may take the cell next: its FP/SIMD state goes to
        // memory, and this CPU lets go of it and of its tables (design D4).
        sync_fp(&mut live, true);
        user::leave_user();
    } else if !ended && fp_mine {
        // Its FP/SIMD state goes to memory, so the next cell to run here
        // can have the registers (design D1 of `lazy-fp-switch`); they stay
        // its until then, and it needs no load if it runs next.
        fp_save_thread(&mut live, key);
    }
    give_back(shared, cpu, live, back);
}

/// How a slice ends when a signal ends the cell, out of the slice's code.
#[cold]
#[inline(never)]
fn signaled(sig: u8) -> Back {
    Back::End(Ending::Signal(sig.into()))
}

/// Reports in `live`'s output that it used up its CPU time quota.
/// Counts the CPU time of a cell with a CPU quota at the end of its slice
/// and ends it past its quota (design D2 of `add-cell-quotas`).
#[cold]
#[inline(never)]
fn check_cpu_quota(live: &mut Live, cpu: usize, back: Back) -> Back {
    if !live.cell.charge_cpu(slice(cpu).0) && !matches!(back, Back::End(_)) {
        out_of_cpu(live);
        return Back::End(Ending::OutOfCpu);
    }
    back
}

pub(super) fn out_of_cpu(live: &mut Live) {
    use core::fmt::Write;
    let mut services = KernelServices {
        capture: live.output.as_mut(),
        echo: live.echo,
        rare: &mut live.rare,
        fp_in_cpu: false,
        waited: false,
    };
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(&mut services),
        "cell {} killed: CPU time quota used up",
        live.cell.id
    );
}
