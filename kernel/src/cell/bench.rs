//! `bench-cell`: the cell benchmarks the kernel prints (`cargo xtask
//! bench`), their clock, and the driver that runs them.

use super::*;

mod accel;
mod cells;
mod children;
mod compare;
mod dataset;
mod multi_core;
#[cfg(feature = "profile")]
mod profile;
mod saves;
mod views;
mod volumes;
mod workloads;

use accel::*;
use cells::*;
use children::*;
pub use compare::compare_with_vms;
pub use dataset::dataset;
use multi_core::*;
#[cfg(feature = "profile")]
use profile::*;
use saves::*;
use views::*;
use volumes::*;
use workloads::*;

/// `bench-cell`: spawns and runs the hello cell repeatedly and prints the
/// median spawn time, the median time to run it to its exit (spawn
/// included), and its page-table frames.
#[cfg_attr(
    feature = "profile",
    allow(unreachable_code, reason = "a profile build runs other measures")
)]
pub fn bench(console: &mut impl Console) {
    use core::fmt::Write;
    #[cfg(feature = "profile")]
    return profiled(console);
    // The Node.js kernel measures Node.js only (its VM has the memory), with
    // `--jitless`, then with its JIT (change `node-jit`), and Bun's the
    // program it compiled.
    if cfg!(any(feature = "node", feature = "bun")) {
        let runtimes: &[(&str, Measure)] = match cfg!(feature = "bun") {
            true => &[("bun", bun)],
            false => &[("node", || node(false)), ("node-jit", || node(true))],
        };
        for (name, measure) in runtimes {
            let mut out = rhizo_hal::ConsoleWriter(&mut *console);
            let _ = match measure() {
                Some(m) => writeln!(
                    out,
                    "rhizo-{name} cold_ns={} warm_ns={} flips={} advice_bytes={} \
                     cell_bytes={} copies_bytes={}",
                    m.cold, m.warm, m.flips, m.looked, m.cell, m.copies
                ),
                None => writeln!(out, "rhizo-{name} not packed"),
            };
        }
        return;
    }
    // The packages' kernel measures numpy only (its VM has the memory).
    if cfg!(feature = "packages") {
        let _ = match numpy() {
            Some((cold, warm)) => writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-numpy cold_ns={cold} warm_ns={warm}"
            ),
            None => writeln!(rhizo_hal::ConsoleWriter(console), "rhizo-numpy not packed"),
        };
        // Modules on the same CPython (task 5.1 of `add-cell-modules`).
        if let Some(m) = modules() {
            let _ = writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-modules add_python_ns={} add_numpy_ns={} extra_bytes={} \
                 file_bytes={} full_file_bytes={}",
                m.add_ns.0,
                m.add_ns.1,
                m.extra_bytes,
                m.file_bytes.0,
                m.file_bytes.1
            );
        }
        return;
    }
    if let Some(workload) = crate::wire::options().bench {
        crate::workloads::run(console, workload);
        return;
    }
    if crate::smp::count() > 1 {
        let (serial, parallel, wake, calls_serial, calls_parallel) = multi_core();
        let (one, four, shootdown) = parallel_threads();
        let timer_error = timer_error();
        let (stall, stall_stopped) = host_op_stall();
        let sets = parallel_sets();
        let due = due_together();
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-smp cpus={} serial_ns={serial} parallel_ns={parallel} ipi_wake_ns={wake} \
             threads1_ns={one} threads4_ns={four} shootdown_ns={shootdown} \
             timer_error_ns={timer_error} syscalls_serial_ns={calls_serial} \
             syscalls_parallel_ns={calls_parallel} host_op_stall_ns={stall} \
             host_op_stall_stopped_ns={stall_stopped} parallel_sets_ns={sets} \
             due_together_ns={due}",
            crate::smp::count()
        );
        // A timing channel between two domains (design D12 of
        // `add-cell-hierarchy`): reported, never gated.
        let (period, bits, errors, sets_errors) = covert();
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-covert period_ns={period} bits={bits} errors={errors} \
             sets_errors={sets_errors}"
        );
        return; // the other metrics are measured with one CPU
    }
    benchmarks(console);
    // Again in retired instructions and in core cycles where the PMU counts
    // them (spec `profiling`): the same code measures, so the figures
    // compare.
    let mut w = rhizo_hal::ConsoleWriter(console);
    let Some(pmu) = crate::arch::pmu::init() else {
        let _ = writeln!(w, "rhizo-pmu none");
        return;
    };
    let _ = writeln!(
        w,
        "rhizo-pmu {} counters={} instructions={}",
        pmu.kind,
        pmu.counters,
        if pmu.instructions { "yes" } else { "no" }
    );
    for (clock, name) in [
        (CLOCK_INSTRUCTIONS, "instructions"),
        (CLOCK_CYCLES, "cycles"),
    ] {
        if clock == CLOCK_INSTRUCTIONS && !pmu.instructions {
            continue;
        }
        let _ = writeln!(rhizo_hal::ConsoleWriter(console), "rhizo-pass {name}");
        CLOCK.store(clock, Ordering::Relaxed);
        benchmarks(console);
    }
    CLOCK.store(CLOCK_TIME, Ordering::Relaxed);
}

/// What the benchmarks' clock counts (spec `profiling`).
static CLOCK: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(CLOCK_TIME);
const CLOCK_TIME: u8 = 0;
const CLOCK_INSTRUCTIONS: u8 = 1;
const CLOCK_CYCLES: u8 = 2;

/// The benchmarks' clock: the counter, or the PMU's retired instructions or
/// core cycles.
pub(super) fn bench_clock() -> u64 {
    match CLOCK.load(Ordering::Relaxed) {
        CLOCK_TIME => Counter.cycles(),
        clock => crate::arch::pmu::read().map_or(0, |c| {
            if clock == CLOCK_INSTRUCTIONS {
                c.instructions.unwrap_or(0)
            } else {
                c.cycles
            }
        }),
    }
}

/// [`bench_clock`] ticks in the unit the benchmarks print: nanoseconds, or
/// instructions or cycles as counted.
pub(super) fn bench_ns(ticks: u64) -> Option<u64> {
    match CLOCK.load(Ordering::Relaxed) {
        CLOCK_TIME => timer::cycles_to_ns(ticks),
        _ => Some(ticks),
    }
}

/// Blocks [`crate::balloon::report_work`] takes out and gives back.
const REPORT_WORK_BLOCKS: usize = 8;

/// The benchmarks of one CPU, each printed as a `rhizo-…` line.
fn benchmarks(console: &mut impl Console) {
    use core::fmt::Write;
    if CLOCK.load(Ordering::Relaxed) == CLOCK_TIME {
        let done = rounds(console);
        let _ = writeln!(rhizo_hal::ConsoleWriter(console), "WORK done {done:?}");
        panic!("the rounds are done");
    }
    let (spawn_ns, run_ns, tables) = hello_runs();
    let tagged = switch_ns(Host::new(), false);
    let untagged = switch_ns(Host::new_untagged(), false);
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-cell spawn_ns={spawn_ns} run_ns={run_ns} pt_frames={tables} switch_ns={tagged} \
         switch_untagged_ns={untagged}"
    );
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-fp switch_fp_ns={}",
        switch_fp_ns()
    );
    // KPTI's cost (design D5 of `add-kpti`): the same figures with it
    // forced on (`cell.syscall_ns` itself is on the `rhizo-ops` line).
    let default = user::kpti();
    user::set_kpti(true);
    let syscall_kpti = bench_ns(syscall_ticks()).unwrap_or(0);
    let switch_kpti = switch_ns(Host::new(), false);
    let (_, run_kpti, _) = hello_runs();
    user::set_kpti(default);
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-kpti default={} syscall_kpti_ns={syscall_kpti} switch_kpti_ns={switch_kpti} \
         run_kpti_ns={run_kpti}",
        default as u8
    );
    // The first pass only: forking 50 MiB and writing it needs most of
    // the memory, which the kernel heap grown by the first pass keeps.
    if CLOCK.load(Ordering::Relaxed) == CLOCK_TIME {
        let f = fork_and_templates();
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-fork fork_ns={} fork_touch_ns={} fork_pt_frames={} spawn_from_template_ns={} \
             large_write_bytes={}",
            f[0],
            f[1],
            f[2],
            f[3],
            large_write_bytes()
        );
    }
    // A switch while cells share by weight (design D23 of
    // `add-cell-hierarchy`). Right after the forks: the AArch64
    // runner's instruction counts keep only what is printed before its
    // run's time limit.
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-shares switch_ns={} same_pointer_ns={} switch_1k_ns={}",
        switch_domains_ns(),
        switch_same_pointer_ns(),
        switch_1k_domains_ns()
    );
    let (cold, warm) = workload();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-workload cold_ns={cold} warm_ns={warm}"
    );
    // Right after it: a cheap figure, printed early enough for the AArch64
    // runner's instruction counts (change `add-wasm-cell`).
    let (cold, warm) = wasm();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-wasm cold_ns={cold} warm_ns={warm}"
    );
    // The loopback and snapshot figures next, before the language
    // runtimes: the AArch64 runner's instruction counts stop at its run's
    // time limit, which the runtimes reach (change `gate-aarch64-resume`).
    let (pipe, loopback, tcp_resume) = net();
    let egress = egress_check();
    let opened = egress_opened();
    let budget = budget_check();
    let [few, many] = [500, 4000].map(narrow_networks);
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-net pipe_rtt_ns={pipe} loopback_rtt_ns={loopback} tcp_resume_ns={tcp_resume} \
         egress_check_ns={egress} egress_opened_ns={opened} budget_check_ns={budget} \
         narrow_500_ns={few} narrow_4000_ns={many}"
    );
    // What a poll of the card pays for accelerator sessions open and idle.
    if let Some(look) = super::accel::look_ns() {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-accel-look look_ns={look}"
        );
    }
    let s = suspend_resume();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-snapshot suspend_ns={} resume_ns={} resume_eager_ns={} resume_touch_ns={} bytes={} \
         export_ns={} import_ns={} suspend_p90_ns={} suspend_after_export_ns={}",
        s[0],
        s[1],
        s[2],
        s[3],
        s[4],
        s[5],
        s[6],
        s[7],
        s[8]
    );
    // The barrier between domains (design D9 of `contain-speculation`):
    // a switch without it, within one domain, and what it adds to one.
    let same = switch_ns(Host::new(), true);
    crate::arch::speculation::set_barrier(false);
    let without = switch_ns(Host::new(), false);
    crate::arch::speculation::set_barrier(true);
    let with = switch_ns(Host::new(), false);
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-barrier same_domain_ns={same} barrier_ns={}",
        with.saturating_sub(without)
    );
    // Channels and handles (task 2.9 of `add-cell-hierarchy`), still
    // before the language runtimes for the AArch64 instruction counts.
    let [rtt, pass, revoke, grant, policed, input] = channels();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-chan channel_rtt_ns={rtt} handle_pass_ns={pass} revoke_ns={revoke} \
         grant_ns={grant} handle_pass_policed_ns={policed} channel_rtt_input_ns={input}"
    );
    // Host operations on a cell among grants it has nothing to do with
    // (change `index-grants-per-cell`): before the runtimes, for the
    // AArch64 runner, and after the loopback figures, which the sockets
    // its channels leave behind would change.
    let [fork, kill, suspend, resume, end, moved] = crowd();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-crowd fork_ns={fork} kill_ns={kill} suspend_ns={suspend} resume_ns={resume} \
         end_ns={end} move_ns={moved}"
    );
    // The work of one report of a set number of blocks, without the
    // device (task 3.2 of `park-idle-cells`): with the instruction counts,
    // before the runtimes.
    let start = bench_clock();
    if crate::balloon::report_work(REPORT_WORK_BLOCKS) {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-report work_ns={}",
            bench_ns(bench_clock() - start).unwrap_or(0)
        );
    }
    // Shared file views (task 3.5 of `add-cell-hierarchy`): before the
    // runtimes, for the AArch64 runner.
    let [grant, read, own, end] = views();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-view grant_ns={grant} read_ns={read} own_read_ns={own} end_ns={end}"
    );
    // A cell's child through its kernel endpoint (task 4.4 of
    // `add-cell-hierarchy`): before the runtimes, for the AArch64 runner.
    let child = child_spawn();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-child spawn_ns={child}"
    );
    // Volumes (task 3.4b of `add-volumes`): before the runtimes, for the
    // AArch64 runner.
    let _ = match volumes() {
        Some([poll, revoke, suspend, remove]) => writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-volume poll_ns={poll} revoke_copies_ns={revoke} suspend_copies_ns={suspend} remove_open_ns={remove}"
        ),
        None => writeln!(rhizo_hal::ConsoleWriter(console), "rhizo-volume no disk"),
    };
    // The dynamic program, whose file pages the page cache finds (change
    // `count-dynamic-start`): before the runtimes, for the AArch64 runner.
    if let Some((run, template)) = dynamic() {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-dynamic run_ns={run} template_ns={template}"
        );
    }
    // The same program as a command of a loaded image (task 3.2 of
    // `add-images`).
    if let Some([own, published]) = image_runs() {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-image run_ns={own} published_ns={published}"
        );
    }
    // Before the figures below on purpose: the interpreter churns through
    // memory, and the figures after it must not depend on that (design D2
    // of `reuse-freed-frames`).
    if let Some((cold, warm)) = python() {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-python cold_ns={cold} warm_ns={warm}"
        );
    }
    if let Some((cold, warm)) = cpython() {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-cpython cold_ns={cold} warm_ns={warm}"
        );
    }
    match agent_figures() {
        Ok([turn, model, suspend_resume, fork]) => {
            let _ = writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-agent turn_ns={turn} model_ns={model} suspend_resume_ns={suspend_resume} \
                 fork_ns={fork}"
            );
        }
        Err(why) => {
            let _ = writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-agent skipped: {why}"
            );
        }
    }
    let (idle, suspended) = density();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-density idle_bytes={idle} suspended_bytes={suspended}"
    );
    // The second suspend of an agent (design D8 of `incremental-suspend`):
    // after the figures the instruction counts keep, which it would move.
    let [diff, diff_bytes] = suspend_diff();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-diff suspend_ns={diff} bytes={diff_bytes}"
    );
    let (create, wake) = threads();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-threads create_ns={create} futex_wake_ns={wake}"
    );
    let (write_read, fork_files) = files();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-files write_read_ns={write_read} fork_ns={fork_files}"
    );
    // After the figures the instruction counts gate, which they could move.
    let [raise, rtt] = signals();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-signal raise_ns={raise} rtt_ns={rtt}"
    );
    let copy = copy_rewrites_files();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-copy rewrites_files_ns={copy}"
    );
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-proc exec_ns={}",
        execs()
    );
    if let Some(hit) = hit() {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-volume-hit read_ns={hit}"
        );
    }
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-file make_ns={}",
        make_file()
    );
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-thread end_ns={}",
        thread_end()
    );
    // By the cell's own clock, so in timed runs only.
    if CLOCK.load(Ordering::Relaxed) == CLOCK_TIME {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-alarm late_ns={}",
            alarm_late()
        );
    }
    match wire_rtts() {
        Ok((rtt, rules, budget)) => {
            let _ = writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-wire tcp_rtt_ns={rtt} tcp_rtt_rules_ns={rules} tcp_rtt_budget_ns={budget}"
            );
            // Timed runs have a card; those that count instructions, none.
            if CLOCK.load(Ordering::Relaxed) == CLOCK_TIME
                && let Some(round) = fsync_busy()
            {
                let _ = writeln!(
                    rhizo_hal::ConsoleWriter(console),
                    "rhizo-volume-busy fsync_ns={round}"
                );
                if let Some(s) = speed() {
                    let _ = writeln!(
                        rhizo_hal::ConsoleWriter(console),
                        "rhizo-volume-speed load_ns={} attach_ns={} grow_ns={} grow_hold_ns={} \
                         grow_hold_large_ns={}{}",
                        s.load,
                        s.attach,
                        s.grow,
                        s.grow_hold,
                        s.grow_hold_large,
                        s.cell.trim_end()
                    );
                }
            }
        }
        Err(why) => {
            let _ = writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-wire skipped: {why}"
            );
        }
    }
    // A cell's model sessions (task 1.6 of `add-accelerators`): timed by
    // the cell against the broker on the host, so in timed runs only.
    if CLOCK.load(Ordering::Relaxed) == CLOCK_TIME {
        let _ = match accel_figures() {
            Ok((open, token)) => writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-accel session_open_ns={open} token_rtt_ns={token}"
            ),
            Err(why) => writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-accel skipped: {why}"
            ),
        };
        // A long session forked, then saved and loaded (task 2.6): the
        // prefill a count, but through the broker on the host as well.
        let _ = match accel_sessions() {
            Ok(f) => writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-accel-kv fork_ns={} prefilled={} restore_ns={} kv_bytes={}",
                f.fork_ns,
                f.prefilled,
                f.restore_ns,
                f.kv_bytes
            ),
            Err(why) => writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-accel-kv skipped: {why}"
            ),
        };
        // Ten suspended forks of one session (task 2.3): their KV frames,
        // a count.
        let _ = match kv_shared() {
            Ok((shared, copies)) => writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-accel-shared kv_shared_bytes={shared} copies_bytes={copies}"
            ),
            Err(why) => writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-accel-shared skipped: {why}"
            ),
        };
        // Cache writes of forks on a hosted model (task 3.3): a count, but
        // through the broker on the host as well.
        let _ = match api_cache_writes() {
            Ok(writes) => writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-accel-api cache_writes={writes}"
            ),
            Err(why) => writeln!(
                rhizo_hal::ConsoleWriter(console),
                "rhizo-accel-api skipped: {why}"
            ),
        };
    }
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-ops syscall_ns={}",
        bench_ns(syscall_ticks()).unwrap_or(0)
    );
    // A diff save and a first write to a clean page (task 4.1 of
    // `diff-save`): after every figure the instruction counts gate, which
    // it would move, and before those of timed runs only.
    let [save, save_bytes, fault] = save_diff();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-save diff_ns={save} diff_bytes={save_bytes} track_fault_ns={fault}"
    );
    // The exposure check near its bound of work (design D10 of
    // `park-idle-cells`): after every figure the instruction counts gate
    // and the diff save's, which it would move.
    let [check, units] = exposure();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-exposure check_ns={check} units={units}"
    );
    // How evenly domains share a CPU (design D23 of `add-cell-hierarchy`):
    // a second of time, so in timed runs only, and last of the cell
    // figures.
    if CLOCK.load(Ordering::Relaxed) == CLOCK_TIME {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-share domain_share_pct={}",
            domain_share_pct()
        );
    }
    // The longest stretch a CPU spent reporting free blocks, from the idle
    // loop and on the running path (task 2.7 of `park-idle-cells`).
    // And the blocks reported, those of them reported before included
    // (design D2 of `report-what-stays-free`).
    let (look, due) = crate::balloon::longest_ns();
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(console),
        "rhizo-balloon longest_idle_look_ns={look} longest_running_report_ns={due} \
         reported_blocks={} again_blocks={}",
        crate::balloon::reported(),
        crate::balloon::again()
    );
    // How long the steps of a save hold their CPU (task 3.1b of
    // `speed-up-snapshot-transfers`): in timed runs only, and after the
    // figures above, which the interpreter's memory would move.
    if CLOCK.load(Ordering::Relaxed) == CLOCK_TIME
        && let Some(held) = saves()
    {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-save-steps step_ns={} beside_ns={} sum_ns={} pages={} bytes={}",
            held.step,
            held.beside,
            held.sum,
            held.pages,
            held.bytes
        );
    }
    // In timed runs only, and after the figures above, which its memory
    // could move.
    if CLOCK.load(Ordering::Relaxed) == CLOCK_TIME {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-promote files_ns={}",
            promote_files()
        );
    }
    // Memory a busy VM keeps backed after a burst (design D3 of
    // `report-what-stays-free`), in the first pass only, last but one: the
    // host reads the VMM's memory at its two marks.
    if CLOCK.load(Ordering::Relaxed) == CLOCK_TIME
        && busy_backed(&mut rhizo_hal::ConsoleWriter(console)).is_some()
    {
        let _ = writeln!(rhizo_hal::ConsoleWriter(console), "rhizo-busy marked");
    }
    // Memory given back to the host (task 3.2 of `park-idle-cells`), in
    // the first pass only, and last: after its full report, a later
    // benchmark would make the host back its memory again in its timings.
    if CLOCK.load(Ordering::Relaxed) == CLOCK_TIME
        && let Some(r) = returned(&mut rhizo_hal::ConsoleWriter(console))
    {
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(console),
            "rhizo-returned touched_bytes={} held_bytes={} heap_bytes={} reported_bytes={} \
             broken_bytes={} unreported_bytes={} other_bytes={}",
            r.touched,
            r.held,
            r.heap,
            r.reported,
            r.broken,
            r.unreported,
            r.other()
        );
    }
}

/// Rounds of a repeated measure (design D4 of `add-cell-files`).
const ROUNDS: usize = 5;

/// The minimum over [`ROUNDS`] consecutive rounds of each round's median:
/// the operation's cost, not the noise of its slowest moment.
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
