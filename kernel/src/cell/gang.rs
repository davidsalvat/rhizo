//! A cell whose threads run on several CPUs at once (a [`Gang`]): the
//! cell lock, joining and leaving, and TLB shootdowns.

use super::*;

/// A cell whose threads run on several CPUs at once (design D3 of
/// `add-parallel-threads`): the cell behind its own lock, and what the CPUs
/// running it read without that lock.
pub(super) struct Gang {
    /// The cell, its threads and where they run: locked around system
    /// calls, faults that change its tables, and choosing threads.
    cell: Global<GangCell>,
    id: u32,
    /// Its cell's domain: a host operation that changes it takes the cell
    /// off its CPUs first, which ends the gang.
    domain: u32,
    root: u64,
    tag: u16,
    /// Whether its CPU profile hides features (design D3 of
    /// `add-cpu-profile`): `CPUID` faults on the CPUs running it.
    hides: bool,
    /// Its CPU time counts against a quota: the same for as long as the gang
    /// lasts, as a quota only changes in a cell every CPU gave back
    /// (`Host::with_live`, checked in [`leave_gang`]).
    counted: bool,
    /// [`Live::clean`], read as CPUs enter the cell's code.
    pub(super) clean: AtomicU32,
    /// The cell ended: the CPUs running its threads leave (design D6).
    ending: AtomicBool,
    /// The cell has signal state: a CPU looks for signals its thread can
    /// take at its turn and at timer interrupts (design D4 of
    /// `add-signals`).
    signals: AtomicBool,
    /// Its translations are shrinking: the other CPUs keep out of its code
    /// (design D7; x86_64 only).
    hold: AtomicBool,
}

/// What a gang's lock protects.
struct GangCell {
    live: Box<Live>,
    /// The thread each CPU runs (0: none).
    busy: [u32; MAX_CPUS],
    /// How the cell ended, once it has.
    ending: Option<Ending>,
    /// What it offers to other CPUs in [`Shared::gangs`]: runnable threads
    /// no CPU runs, and the earliest deadline of its waiting threads.
    offer: (u32, Option<u64>),
}

/// A running [`Gang`], as `Shared::gangs` records it, and its cell's
/// identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct GangPtr(pub(super) NonNull<Gang>, pub(super) u32);

// SAFETY: the pointer is a handle that CPUs pass under the host's lock; the
// gang behind it is shared through its own lock and atomics only.
unsafe impl Send for GangPtr {}

/// The cell whose code each CPU runs and a sequence number, odd while it
/// runs it (`id << 32 | sequence`; design D7, x86_64 only).
static IN_CELL: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// What a CPU does after a section under a gang's lock.
enum After {
    /// Its thread runs on.
    Resume,
    /// Its thread stopped and was put back: this one (whose registers the
    /// CPU now holds) runs next, or the CPU leaves.
    Switch(Option<u32>),
    /// It leaves the cell (its thread was put back, or the cell ended).
    Leave,
}

impl Gang {
    /// Runs `f` under the cell's lock, then offers what the cell has for
    /// other CPUs and lets them back into its code.
    fn locked<R>(
        &self,
        shared: &Global<Shared>,
        ptr: GangPtr,
        f: impl FnOnce(&mut GangCell) -> R,
    ) -> R {
        self.cell.with(|cell| {
            let result = f(cell);
            cell.offer(shared, ptr);
            if self.hold.load(Ordering::Relaxed) {
                self.hold.store(false, Ordering::Release);
            }
            result
        })
    }

    /// Keeps every other CPU out of the cell's code until the end of the
    /// section under the cell's lock (design D7): interrupts those that run
    /// its code, waits until they left it, and marks them stale.
    /// Nothing to do where TLB invalidations are broadcast.
    pub(super) fn hold_others(&self, cpu: usize) {
        if user::TLB_FLUSH_IS_BROADCAST || self.hold.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut seen = [0u64; MAX_CPUS];
        for (other, word) in seen.iter_mut().enumerate().take(crate::smp::count()) {
            let now = IN_CELL[other].load(Ordering::SeqCst);
            if other != cpu && now >> 32 == self.id as u64 && now & 1 == 1 {
                *word = now;
                crate::smp::wake(other);
            }
        }
        for (other, &word) in seen.iter().enumerate() {
            while word != 0 && IN_CELL[other].load(Ordering::Acquire) == word {
                core::hint::spin_loop();
            }
        }
        // Only now: a CPU that was on its way in, past its look at `hold`,
        // may have flushed and said so in `clean` until it left, before the
        // tables change.
        self.clean
            .store(flushed_by_kernel_on(cpu), Ordering::SeqCst);
    }

    /// Runs thread code of the cell on `cpu` from `regs`; `None` when the
    /// cell ended. Where flushes are per CPU, publishes that this CPU runs
    /// the cell's code, and stays out while another CPU holds it out
    /// (design D7: either this CPU sees the hold, or the holder sees it here
    /// and interrupts it).
    fn enter(&self, cpu: usize, regs: &mut Registers) -> Option<Trap> {
        // This CPU's word while it runs the cell's code, and after.
        let (mut inside, mut outside) = (0, 0);
        if !user::TLB_FLUSH_IS_BROADCAST {
            loop {
                let sequence = (IN_CELL[cpu].load(Ordering::Relaxed) as u32).wrapping_add(1) | 1;
                inside = (self.id as u64) << 32 | sequence as u64;
                outside = (self.id as u64) << 32 | sequence.wrapping_add(1) as u64;
                IN_CELL[cpu].store(inside, Ordering::SeqCst);
                if !self.hold.load(Ordering::SeqCst) {
                    break;
                }
                IN_CELL[cpu].store(outside, Ordering::SeqCst);
                self.cell.with(|_| ()); // until the holder's section ends
            }
        }
        let trap = if self.ending.load(Ordering::Acquire) {
            None
        } else {
            let flush = self.clean.load(Ordering::SeqCst) & (1 << cpu) == 0;
            #[cfg(feature = "ktest")]
            check_holder(cpu, self.tag, self.id, flush);
            if flush {
                self.clean.fetch_or(flushed_on(cpu), Ordering::SeqCst);
            }
            let _p = cost::scope(Part::Cell);
            Some(user::enter_user(self.root, self.tag, flush, regs))
        };
        if inside != 0 {
            IN_CELL[cpu].store(outside, Ordering::Release);
        }
        trap
    }
}

impl GangCell {
    /// Records how many CPUs run the cell's threads now, if that is the
    /// most so far: each holds its thread from the moment it is chosen until
    /// it is put back, so those stints overlap.
    fn count_busy(&mut self) {
        let busy = self.busy.iter().filter(|&&tid| tid != 0).count() as u32;
        self.live.peak = self.live.peak.max(busy);
    }

    /// Chooses the next thread for `cpu` (turns by identifier, skipping the
    /// threads other CPUs run; design D5) and copies its registers into
    /// `regs`, the CPU's; `None` if there is none.
    /// When no thread can run and the cell's timer is due, the timer fires
    /// here, under the cell lock, and a thread it woke is chosen (task 3.1
    /// of `add-signals`).
    fn choose(&mut self, gang: &Gang, cpu: usize, now: u64, regs: &mut Registers) -> Option<u32> {
        if self.ending.is_some() {
            return None;
        }
        let busy = self.busy;
        let (last, idle) = (self.live.last, |t| busy.contains(&t));
        let mut tid = self.live.cell.threads.pick(now, last, idle);
        if tid.is_none() && self.live.cell.threads.alarm <= now {
            signals::fire_timer(&mut self.live, Some((gang, cpu)), fp_key(gang.id, 0));
            tid = self.live.cell.threads.pick(now, last, idle);
        }
        let tid = tid?;
        let threads = &mut self.live.cell.threads;
        *regs = threads.get(tid)?.regs;
        self.busy[cpu] = tid;
        self.live.last = tid;
        self.count_busy();
        self.live.cpus |= 1 << cpu;
        self.live.cell.ran = true;
        if self.live.cell.threads.open == tid {
            // As in `run_slice`: the kernel goes on with its cut call.
            let live = &mut *self.live;
            live.abi.go_on(&mut live.cell);
            *regs = *live.cell.regs();
            let after = self.syscall(gang, cpu, tid, regs);
            // This CPU too: the cell's tables may not be loaded here, and a
            // flush per CPU then missed its tag. Before the end of the
            // section, as in `signals::with_cell`.
            gang.clean.store(0, Ordering::SeqCst);
            return match after {
                After::Resume => Some(tid),
                After::Switch(next) => next,
                After::Leave => None,
            };
        }
        Some(tid)
    }

    /// Puts back thread `tid`, which `cpu` stops running: its registers
    /// `regs` (unless the table holds them already), and its FP/SIMD state
    /// if this CPU's registers hold it, before another CPU can choose it.
    fn put_back(&mut self, cpu: usize, tid: u32, regs: Option<&Registers>) {
        self.busy[cpu] = 0;
        let key = fp_key(self.live.cell.id, tid);
        let thread = self.live.cell.threads.get_mut(tid);
        if let Some(thread) = thread {
            if let Some(regs) = regs {
                thread.regs = *regs;
            }
            if fp_owner() == key {
                user::fp_save(&mut thread.regs.fp);
            }
        }
        if fp_owner() == key {
            set_fp_owner(FP_STALE);
        }
    }

    /// Ends the cell: records how, and interrupts the other CPUs running its
    /// threads so they leave (design D6).
    fn end(&mut self, gang: &Gang, cpu: usize, ending: Ending) {
        self.ending.get_or_insert(ending);
        gang.ending.store(true, Ordering::Release);
        self.busy[cpu] = 0;
        for (other, &tid) in self.busy.iter().enumerate() {
            if tid != 0 {
                crate::smp::wake(other);
            }
        }
    }

    /// The system call of thread `tid`, whose registers are `regs`, running
    /// on `cpu` (design D4: it becomes the current thread for the call).
    fn syscall(&mut self, gang: &Gang, cpu: usize, tid: u32, regs: &mut Registers) -> After {
        if self.ending.is_some() {
            return After::Leave; // nothing takes effect after the end
        }
        let threads = &mut self.live.cell.threads;
        threads.make_current(tid);
        threads.current_mut().regs = *regs;
        let pt = PageTable::<Format>::from_root(gang.root);
        let fp_in_cpu = fp_owner() == fp_key(gang.id, tid);
        let (outcome, _) = syscall(&mut self.live, pt, fp_in_cpu, Some((gang, cpu)));
        match outcome {
            Outcome::Resume => {
                *regs = *self.live.cell.regs();
                After::Resume
            }
            // Delivered as the thread's turn starts again (`run_gang`).
            Outcome::Signal => {
                gang.signals.store(true, Ordering::Relaxed);
                *regs = *self.live.cell.regs();
                After::Switch(Some(tid))
            }
            Outcome::Signaled(sig) => {
                self.end(gang, cpu, Ending::Signal(sig.into()));
                After::Leave
            }
            // The last thread of a gang goes on in a slice of its own.
            Outcome::Yield | Outcome::Replace => {
                self.put_back(cpu, tid, None);
                After::Leave
            }
            Outcome::Block => {
                self.put_back(cpu, tid, None);
                After::Switch(self.choose(gang, cpu, now_ns(), regs))
            }
            Outcome::Exit(status) => {
                self.end(gang, cpu, Ending::Exit(status));
                After::Leave
            }
        }
    }

    /// Delivers the signals thread `tid`, whose registers are `regs`, can
    /// take before it runs on `cpu`; returns whether it runs on (the cell
    /// did not end).
    fn deliver(&mut self, gang: &Gang, cpu: usize, tid: u32, regs: &mut Registers) -> bool {
        if self.ending.is_some() {
            return false;
        }
        if self.live.cell.threads.waits_for_open(tid) {
            return true; // no frame is written meanwhile: at its next turn
        }
        let threads = &mut self.live.cell.threads;
        threads.make_current(tid);
        threads.current_mut().regs = *regs;
        match signals::deliver(&mut self.live, Some((gang, cpu)), fp_key(gang.id, tid)) {
            Some(sig) => {
                self.end(gang, cpu, Ending::Signal(sig.into()));
                false
            }
            None => {
                *regs = *self.live.cell.regs();
                true
            }
        }
    }

    /// A fault of thread code on `cpu`: resolved (a page brought in, the
    /// stack grown, a copy-on-write page copied, or a page another CPU
    /// mapped meanwhile), its thread `tid` enters the handler of the
    /// fault's signal (its turn starts again, to load its FP/SIMD state),
    /// or the cell ends.
    fn fault(
        &mut self,
        gang: &Gang,
        cpu: usize,
        tid: u32,
        fault: &UserFault,
        regs: &mut Registers,
    ) -> After {
        if self.ending.is_some() {
            return After::Leave;
        }
        if self.live.cell.threads.waits_for_open(tid) {
            // It faults again, or not, once the other's memory call ended,
            // which this CPU goes on with if none does (design D4 of
            // `bound-long-calls`).
            if fault.rests() {
                slice::rests(&mut self.live.cell, tid, now_ns());
            }
            self.put_back(cpu, tid, Some(regs));
            return After::Switch(self.choose(gang, cpu, now_ns(), regs));
        }
        let pc = regs.pc;
        let live = &mut *self.live;
        let pt = PageTable::<Format>::from_root(gang.root);
        if let Some(addr) = fault.missing_page() {
            if live.demand.lazy.as_mut().is_some_and(|l| {
                let _p = cost::scope(Part::Fault);
                l.page_in(&pt, &live.frames, addr)
            }) {
                if live.demand.lazy.as_ref().is_some_and(|l| l.left == 0) {
                    live.demand.lazy = None;
                }
                return After::Resume;
            }
            if grow_live(live, &pt, Some((gang, cpu)), addr)
                || back_wx(live, &pt, &mut CellTlb::new(Some((gang, cpu))), addr)
            {
                return After::Resume;
            }
            if pt.translate(&DirectMap, addr).is_some() {
                CpuTlb.flush_page(addr & !(FRAME_SIZE - 1));
                return After::Resume;
            }
        }
        if let Some(addr) = fault.write_denied()
            && sharing(live.shares, || {
                resolve_write(
                    &pt,
                    &mut CellTlb::new(Some((gang, cpu))),
                    &live.frames,
                    addr,
                )
            })
        {
            return After::Resume;
        }
        // Write-or-execute pages (design D3 of `node-jit`).
        if let Some(addr) = fault.exec_denied()
            && sharing(live.shares, || {
                resolve_exec(
                    &pt,
                    &mut CellTlb::new(Some((gang, cpu))),
                    &live.frames,
                    addr,
                )
            })
        {
            return After::Resume;
        }
        if let Some(addr) = fault.write_denied()
            && !writes_own_code(&pt, pc, addr)
            && sharing(live.shares, || {
                resolve_write_wx(
                    &pt,
                    &mut CellTlb::new(Some((gang, cpu))),
                    &live.frames,
                    addr,
                )
            })
        {
            return After::Resume;
        }
        if live.cell.signals.is_some() {
            let threads = &mut live.cell.threads;
            threads.make_current(tid);
            threads.current_mut().regs = *regs;
            if signals::fault(live, Some((gang, cpu)), fp_key(gang.id, tid), fault) {
                let now = now_ns();
                if fault.rests() && slice::rests(&mut live.cell, tid, now) {
                    self.put_back(cpu, tid, None);
                    return After::Switch(self.choose(gang, cpu, now, regs));
                }
                *regs = *live.cell.regs();
                return After::Switch(Some(tid));
            }
        }
        live.cell.threads.make_current(tid);
        live.cell.threads.current_mut().regs = *regs;
        if last_try(live, &pt, Some((gang, cpu)), fault) {
            return After::Resume;
        }
        let mut services = KernelServices {
            capture: live.output.as_mut(),
            echo: live.echo,
            random: &mut live.random,
            fp_in_cpu: false,
            waited: false,
        };
        fault.report(&mut services, live.cell.id);
        self.end(gang, cpu, Ending::Fault);
        After::Leave
    }

    /// Counts `ns` of CPU time this CPU ran the cell's threads; ends the
    /// cell, and returns `false`, if that used up its quota (design D2 of
    /// `add-cell-quotas`).
    fn charge_cpu(&mut self, gang: &Gang, cpu: usize, ns: u64) -> bool {
        let within = self.live.cell.charge_cpu(ns);
        if !within && self.ending.is_none() {
            out_of_cpu(&mut self.live);
            self.end(gang, cpu, Ending::OutOfCpu);
        }
        within
    }

    /// Records in `Shared::gangs` what the cell offers other CPUs, if that
    /// changed, and wakes idle CPUs for it (design D5).
    fn offer(&mut self, shared: &Global<Shared>, ptr: GangPtr) {
        // Nothing for other CPUs once the cell ends, or while the host waits
        // for every CPU to leave it.
        let offer = if self.ending.is_some() || claimed(self.live.cell.id) {
            (0, None)
        } else {
            let busy = &self.busy;
            let threads = &self.live.cell.threads;
            let spare = threads
                .iter()
                .filter(|t| t.wait.is_ready() && !busy.contains(&t.tid))
                .count() as u32;
            (spare, threads.wake_at())
        };
        if offer == self.offer {
            return;
        }
        let new_deadline = offer.1.is_some() && offer.1 != self.offer.1;
        self.offer = offer;
        let wake = shared.with(|s| {
            s.gangs.offer(ptr, offer.0, offer.1);
            // As many idle CPUs as threads offered; one for a new deadline,
            // so that it waits no longer than that.
            let wanted = if offer.0 > 0 {
                offer.0
            } else {
                new_deadline as u32
            };
            // Only those that may run it (exclusive CPU sets).
            let may = s.sched.allowed(self.live.cell.id) as u32;
            let (mut idle, mut wake) = (s.idle & may, 0u32);
            for _ in 0..wanted {
                let lowest = idle & idle.wrapping_neg();
                wake |= lowest;
                idle &= !lowest;
            }
            wake
        });
        for other in 0..crate::smp::count() {
            if wake & (1 << other) != 0 {
                crate::smp::wake(other);
            }
        }
    }
}

/// Turns `live`, taken by `cpu`, into a gang that other CPUs may join, and
/// runs its threads; `keep` keeps its current thread on this CPU (it just
/// made another).
pub(super) fn start_gang(shared: &Global<Shared>, cpu: usize, live: Box<Live>, keep: bool) {
    let gang = Box::new(Gang {
        id: live.cell.id,
        domain: live.cell.domain,
        root: live.cell.root,
        tag: live.tag,
        hides: live.cell.cpu.hides(),
        clean: AtomicU32::new(live.clean),
        ending: AtomicBool::new(false),
        counted: live.cell.quota.cpu_ns != u64::MAX,
        signals: AtomicBool::new(live.cell.signals.is_some()),
        hold: AtomicBool::new(false),
        cell: Global::new(GangCell {
            live,
            busy: [0; MAX_CPUS],
            ending: None,
            offer: (0, None),
        }),
    });
    let id = gang.id;
    let ptr = GangPtr(NonNull::from(Box::leak(gang)), id);
    shared.with(|s| s.gangs.start(cpu, ptr));
    // SAFETY: just made from a box; only the last CPU to leave frees it.
    let gang = unsafe { ptr.0.as_ref() };
    let mut regs = Registers::default();
    let first = gang.locked(shared, ptr, |cell| {
        if !keep {
            return cell.choose(gang, cpu, now_ns(), &mut regs);
        }
        let current = cell.live.cell.threads.current();
        let tid = current.tid;
        regs = current.regs;
        cell.busy[cpu] = tid;
        cell.live.last = tid;
        cell.count_busy();
        Some(tid)
    });
    run_gang(shared, cpu, ptr, first, regs);
}

/// Runs a thread of `ptr`, which `cpu` just joined (design D5): the one it
/// offered, unless another CPU took it meanwhile. `nudged`: a socket of the
/// cell changed or input came for it while it ran ([`Shared::nudged`]).
/// While some CPU always runs the cell, it is never filed, and this is where
/// its waiting threads look again.
pub(super) fn join_gang(shared: &Global<Shared>, cpu: usize, ptr: GangPtr, nudged: bool) {
    // SAFETY: `cpu` is counted in `Shared::gangs` for this gang (it just
    // joined), so the gang stays alive until it leaves.
    let gang = unsafe { ptr.0.as_ref() };
    barrier::before(cpu, gang.domain);
    let mut regs = Registers::default();
    let first = gang.locked(shared, ptr, |cell| {
        // `Gangs::join` took one offered thread (or the deadline).
        match &mut cell.offer {
            (spare @ 1.., _) => *spare -= 1,
            (_, wake) => *wake = None,
        }
        if nudged {
            take_input(&mut cell.live);
            cell.live.cell.threads.wake_io();
            disk_looked(&mut cell.live);
        }
        cell.choose(gang, cpu, now_ns(), &mut regs)
    });
    run_gang(shared, cpu, ptr, first, regs);
}

/// Runs threads of the gang `ptr` on `cpu`, `first` (whose registers are
/// `regs`) first, until this CPU leaves the cell: its thread blocks and no
/// other is left for it, yields, or its slice ends, or the cell ends
/// (design D1 of `add-parallel-threads`).
fn run_gang(
    shared: &Global<Shared>,
    cpu: usize,
    ptr: GangPtr,
    first: Option<u32>,
    mut regs: Registers,
) {
    // SAFETY: `cpu` is counted in `Shared::gangs` for this gang until
    // `leave_gang` below, and only the last CPU to leave frees it.
    let gang = unsafe { ptr.0.as_ref() };
    // As in `run_slice`: the first tick may predate the slice.
    let mut ticks = 0;
    let taken = taken(cpu);
    let mut next = first;
    user::cpu_view(|| gang.hides);
    while let Some(tid) = next.take() {
        // Signals the thread can take before its code runs (design D4 of
        // `add-signals`).
        if gang.signals.load(Ordering::Relaxed)
            && !gang.locked(shared, ptr, |cell| cell.deliver(gang, cpu, tid, &mut regs))
        {
            break;
        }
        let key = fp_key(gang.id, tid);
        fp_enter(key, &regs);
        next = loop {
            if claimed(gang.id) {
                // The host waits for the cell: this CPU leaves it.
                gang.locked(shared, ptr, |cell| cell.put_back(cpu, tid, Some(&regs)));
                break None;
            }
            let Some(trap) = gang.enter(cpu, &mut regs) else {
                break None;
            };
            match trap {
                Trap::Syscall => {
                    match gang.locked(shared, ptr, |cell| cell.syscall(gang, cpu, tid, &mut regs)) {
                        After::Resume => continue,
                        After::Switch(next) => break next,
                        After::Leave => break None,
                    }
                }
                Trap::FpUnavailable => fp_first_use(key, &mut regs),
                Trap::Sample => cost::sample(gang.id, regs.pc),
                Trap::Interrupt => {
                    if cost::timer_sampling() {
                        cost::sample(gang.id, regs.pc);
                    }
                    ticks += 1;
                    if (ticks >= cost::ticks_per_slice()
                        || volumes::cuts_slice(cpu, taken)
                        || told_to_leave(cpu, gang.id))
                        && !gang.ending.load(Ordering::Acquire)
                    {
                        // The end of this CPU's slice, or a walk stops the
                        // cell: it looks at the run
                        // queues again (a waiting cell goes first).
                        gang.locked(shared, ptr, |cell| cell.put_back(cpu, tid, Some(&regs)));
                        break None;
                    }
                    // A signal another CPU sent it, at most a tick late.
                    if gang.signals.load(Ordering::Relaxed) {
                        break Some(tid);
                    }
                }
                // Under the cell lock: no other CPU changes its tables.
                Trap::Fault(fault)
                    if gang.locked(shared, ptr, |cell| {
                        let pt = PageTable::<Format>::from_root(gang.root);
                        fault.emulate(
                            &mut regs,
                            || seen(cell.live.cell.cpu),
                            |pc| instruction(&pt, pc),
                        )
                    }) =>
                {
                    if fault.rests()
                        && let Some(next) = gang.locked(shared, ptr, |cell| {
                            let now = now_ns();
                            if !slice::rests(&mut cell.live.cell, tid, now) {
                                return None;
                            }
                            cell.put_back(cpu, tid, Some(&regs));
                            Some(cell.choose(gang, cpu, now, &mut regs))
                        })
                    {
                        break next;
                    }
                }
                Trap::Fault(fault) => {
                    match gang.locked(shared, ptr, |cell| {
                        cell.fault(gang, cpu, tid, &fault, &mut regs)
                    }) {
                        After::Resume => {}
                        After::Switch(next) => break next,
                        After::Leave => break None,
                    }
                }
            }
        };
    }
    // Every CPU's time in the cell counts, its waits for the cell's lock
    // included (design D2 of `add-cell-quotas`): only against a quota.
    if gang.counted {
        gang.cell.with(|cell| {
            let used = slice(cpu).0;
            if !cell.charge_cpu(gang, cpu, used) {
                cell.offer(shared, ptr); // nothing any more
            }
        });
    }
    leave_gang(shared, cpu, ptr);
}

/// `cpu` stops running the gang `ptr`; the last CPU to leave turns it back
/// into a cell and gives it back (filed as its threads say, or ended).
fn leave_gang(shared: &Global<Shared>, cpu: usize, ptr: GangPtr) {
    // SAFETY: as in `run_gang`, `cpu` has not left yet.
    let id = unsafe { ptr.0.as_ref() }.id;
    if fp_owner() >> 32 == id as u64 {
        set_fp_owner(FP_STALE); // the cell ended: its FP/SIMD state is moot
    }
    user::leave_user();
    // The last CPU to leave still runs the cell until it gives it back.
    let last = shared.with(|s| {
        let last = s.gangs.leave(cpu, ptr);
        if !last {
            // The last one charges its own as it gives the cell back
            // (design D1 of `charge-gangs`).
            charge_if_shared(s, cpu, id);
            s.on_cpu[cpu] = 0;
        }
        last
    });
    if !last {
        return;
    }
    // SAFETY: `ptr` came from `Box::leak` in `start_gang`, and this was the
    // last CPU counted in `Shared::gangs` for it: removed from there under
    // the lock, no other CPU can reach it any more.
    let gang = unsafe { Box::from_raw(ptr.0.as_ptr()) };
    let Gang {
        cell,
        clean,
        counted,
        ..
    } = *gang;
    let GangCell {
        mut live, ending, ..
    } = cell.into_inner();
    live.clean = clean.into_inner();
    debug_assert_eq!(counted, live.cell.quota.cpu_ns != u64::MAX);
    give_back(shared, cpu, live, ending.map_or(Back::File, Back::End));
}
