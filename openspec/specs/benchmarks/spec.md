# benchmarks Specification

## Purpose
Defines how Rhizo's performance is measured, compared across virtual machine
monitors and against existing sandboxes, recorded as a baseline, and protected
from regressions.

## Requirements

### Requirement: Benchmark command
`cargo xtask bench` SHALL build the release kernel, boot it repeatedly on every
supported VMM available on the host, and report per VMM the median and 90th
percentile of the time to ready and of the in-kernel boot cycles. VMMs that are
unavailable SHALL be reported as skipped, not as failures.

#### Scenario: Comparing VMMs
- **WHEN** `cargo xtask bench` runs on a host with KVM, QEMU, Firecracker and Cloud Hypervisor
- **THEN** it prints one row per VMM with median and p90 time to ready and boot cycles

#### Scenario: Missing VMM
- **WHEN** a VMM binary or KVM is not available
- **THEN** that VMM is listed as skipped with the reason and the command still succeeds

### Requirement: Machine-readable results
The benchmark command SHALL write its results as JSON including the metric
name, value, unit, VMM, environment label and number of runs.

#### Scenario: Results file
- **WHEN** `cargo xtask bench --output results.json` completes
- **THEN** `results.json` contains one entry per metric and VMM with those fields

### Requirement: Deterministic metrics
Alongside timings, the benchmarks SHALL record metrics that do not depend on
machine noise: kernel image size and the number of page-table frames used by
the kernel address space.

#### Scenario: Image size
- **WHEN** the benchmarks run
- **THEN** the results include the release kernel image size in bytes

### Requirement: Baseline and regression gate
The repository SHALL store a baseline of benchmark results per environment.
`cargo xtask bench --check` SHALL fail when a metric is worse than its baseline
by more than the threshold configured for that metric and environment, and
SHALL print which metric regressed and by how much.

#### Scenario: Regression detected
- **WHEN** a change makes the time to ready worse than the baseline by more than its threshold
- **THEN** `cargo xtask bench --check` exits with a non-zero status naming the metric and the regression

#### Scenario: Within threshold
- **WHEN** every metric is within its threshold
- **THEN** `cargo xtask bench --check` succeeds

### Requirement: Noise-aware thresholds
Thresholds SHALL be strict for deterministic metrics and wide for timings
measured on shared CI runners. A separate environment for a dedicated machine
with KVM SHALL use tight timing thresholds.

#### Scenario: Shared CI runner
- **WHEN** the benchmark gate runs in the `ci` environment
- **THEN** timing metrics use the wide thresholds stored for `ci`

### Requirement: Benchmark gate in CI
Every pull request that changes code SHALL run the benchmark gate on the
instruction counts under QEMU with `-icount` only, on both architectures
(`cargo xtask bench --icount-only --check`), each count measured once, and
a failing gate SHALL fail the pull request. Timings SHALL NOT gate pull
requests.

#### Scenario: Slow pull request
- **WHEN** a pull request adds more instructions to a gated operation than its threshold allows
- **THEN** the CI run for that pull request fails naming the `-icount` metric

### Requirement: Comparison chart in the README
`cargo xtask bench --readme` SHALL regenerate a chart in the README comparing
Rhizo's time to ready with a reference sandbox boot measured on the same
machine, and SHALL state the environment and date of the measurement.

#### Scenario: Regenerated chart
- **WHEN** `cargo xtask bench --readme` completes
- **THEN** the README section between the benchmark markers contains a chart, the measured values, the environment label and the date

### Requirement: Suspend and resume metrics
`cargo xtask bench` SHALL report, for a cell with 8 MiB of touched memory,
the time to suspend it (median, and 90th percentile with the first
suspend of the boot included), the time to resume it lazily until it can
run, the time to resume it eagerly, the time to resume it lazily and
touch every page, and the snapshot size in bytes (its heap bytes and the
frames it refers to).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.suspend_us`, `cell.suspend_p90_us`, `cell.resume_us`, `cell.resume_eager_us`, `cell.resume_touch_us` and `cell.snapshot_bytes`, on both architectures

### Requirement: Fork and template metrics
`cargo xtask bench` SHALL report the time to fork a cell with 50 MiB of
memory, the page-table frames that fork allocates, the time to fork and
then write every page, and the time to spawn the `hello` program from a
template.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.fork_us`, `cell.fork_pt_frames`, `cell.fork_touch_us` and `cell.spawn_from_template_us`

### Requirement: Real workload metrics
`cargo xtask bench` SHALL report the time for a real program with an
expensive warm-up to answer one request when started from its executable
and when forked from a template frozen after the warm-up.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `workload.cold_us` and `workload.warm_us`

### Requirement: Comparison table
The README benchmark section SHALL include a table of cell operations next
to the Firecracker and Linux-process measurements of the same run, showing
"—" for anything not measured in that run.

#### Scenario: Missing measurement
- **WHEN** the results have no Firecracker restore figure
- **THEN** the Firecracker column of the resume row shows "—"

### Requirement: Complete results from CI
The benchmark run on main SHALL publish its complete results, so the
README can be regenerated from them exactly. They SHALL be published as
one file, the results JSON itself, as a workflow artifact, whatever their
size and also when the gate fails.

#### Scenario: Large results
- **WHEN** the results JSON is larger than one annotation
- **THEN** the run's `bench-results` artifact holds the whole file, every metric and the `runner` object included

#### Scenario: Failed gate
- **WHEN** the timing gate fails on main
- **THEN** the run still publishes its `bench-results` artifact

### Requirement: File metrics
`cargo xtask bench` SHALL report the time for a cell to create, write and
read back 1 MiB of file data, and the time to fork a cell holding 16 MiB of
files.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.file_write_read_us` and `cell.fork_with_files_us`

### Requirement: Robust cell figures
Each cell figure of a `bench-cell` run SHALL be the minimum, over several
rounds, of the median of each round.

#### Scenario: One slow round
- **WHEN** one round of a cell benchmark is slowed down by its host
- **THEN** the reported figure is that of the fastest round

### Requirement: File metrics are gated
The `ci` baseline SHALL include `cell.file_write_read_us` and
`cell.fork_with_files_us` for every VMM that measures cells, so the
benchmark run on main fails when a change makes them slower beyond the
threshold.

#### Scenario: Slower file input and output
- **WHEN** a change makes `cell.file_write_read_us` slower than its `ci` baseline by more than the timing threshold
- **THEN** `cargo xtask bench --env ci --check` fails and names the metric

### Requirement: Density metrics
`cargo xtask bench` SHALL report `cell.idle_bytes`, the memory each of 1000
idle cells forked from a template costs, and `cell.suspended_bytes`, the
size of an idle cell's snapshot, as deterministic metrics.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel
- **THEN** the results contain `cell.idle_bytes` and `cell.suspended_bytes`

### Requirement: Python workload metrics
Where MicroPython is built, `cargo xtask bench` SHALL report the time for a
MicroPython cell to answer one request started cold from its executable
(`workload.python_cold_us`) and forked from a warm template
(`workload.python_warm_us`).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs with MicroPython built
- **THEN** the results contain `workload.python_cold_us` and `workload.python_warm_us`

### Requirement: Thread metrics
`cargo xtask bench` SHALL report `cell.thread_create_us`, the time for a
thread of a cell to create a thread that exits at once and to join it, and
`cell.futex_wake_ns`, the time for one thread to wake another blocked on a
futex until that one runs (half of a ping-pong round trip), for every VMM
that measures cells.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.thread_create_us` and `cell.futex_wake_ns`

### Requirement: Network metrics
`cargo xtask bench` SHALL report `cell.pipe_rtt_ns`, the time for a cell to
write one byte into a pipe and read it back, `cell.loopback_rtt_us`, the
round-trip time of a 64-byte message over TCP on 127.0.0.1 between two
threads of one cell (cells no longer share a loopback network), and
`cell.tcp_resume_us`, the time to resume such a cell suspended with an
established loopback connection until it has made one more 64-byte round
trip over it and exited, as robust cell figures.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel where the counter frequency is known
- **THEN** the results contain `cell.pipe_rtt_ns`, `cell.loopback_rtt_us` and `cell.tcp_resume_us`

### Requirement: CPython workload metrics
Where CPython is built, `cargo xtask bench` SHALL report the time for a
CPython cell to answer one agent request started cold from its executable
(`workload.cpython_cold_us`: interpreter start, imports, warm-up and
answer) and forked from a template frozen after the warm-up
(`workload.cpython_warm_us`), for every VMM that measures cells.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs with CPython built
- **THEN** the results contain `workload.cpython_cold_us` and `workload.cpython_warm_us` for guest `rhizo`

### Requirement: Network card metric
Where the VMM gives the kernel a network card and a host echo server,
`cargo xtask bench` SHALL report `net.tcp_rtt_us`, the round-trip time of a
64-byte message between a cell and a TCP echo server on the host; elsewhere
it SHALL report the metric as skipped with the reason.

#### Scenario: Metric present
- **WHEN** `cargo xtask bench` runs on QEMU `microvm` with KVM
- **THEN** the results contain `net.tcp_rtt_us/rhizo/qemu-microvm`

#### Scenario: Metric on PCI VMMs
- **WHEN** `cargo xtask bench` runs on QEMU `q35`, and on Cloud Hypervisor with password-less `sudo` for its tap device
- **THEN** the results contain `net.tcp_rtt_us/rhizo/qemu-q35` and `net.tcp_rtt_us/rhizo/cloud-hypervisor`

### Requirement: Multi-core metrics
`cargo xtask bench` SHALL also boot the `bench-cell` kernel with 4 vCPUs on
every VMM that measures cells and report `cell.parallel_us` (time per
CPU-bound cell when four such cells per CPU run on every CPU),
`cell.scaling_pct` (that batch's time on every CPU, times the number of
CPUs, over its time on one CPU, in percent: 100 is perfect scaling) and
`cell.ipi_wake_us` (handing work to an idle CPU, waking it with an
interrupt, until it is done).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.parallel_us`, `cell.scaling_pct` and `cell.ipi_wake_us`

### Requirement: Parallel thread metrics
The 4-vCPU `bench-cell` boot of `cargo xtask bench` SHALL also report
`cell.thread_scaling_pct` (the time of `parsum` with 4 threads, times 4,
over its time with 1 thread, in percent: 100 is perfect scaling) and
`cell.shootdown_us` (one `munmap` of a written page by a thread of a cell
whose other threads run on the other CPUs), on every VMM that measures
cells. A kernel with one CPU SHALL measure the thread metrics of
requirement "Thread metrics" on the single-CPU path, as before.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.thread_scaling_pct` and `cell.shootdown_us`

### Requirement: Laptop workload
`cargo xtask bench` SHALL run a laptop workload on every VMM that gives
the kernel a network card: an `agent` cell frozen as a template after its
warm-up, with a shared folder seeded into its files, 50 agents opened from
it of which 45 are then suspended, and a fake model server on the host
answering HTTP requests after a configurable delay. Every agent SHALL
still be live at the end.

#### Scenario: Agents opened and suspended
- **WHEN** `cargo xtask bench --workload laptop` runs on QEMU `microvm`
- **THEN** 50 agents open from one template, 45 are suspended and resumed, each live one answers turns, and all 50 are live at the end

#### Scenario: No network card
- **WHEN** the VMM gives the kernel no network card or no model server
- **THEN** the laptop workload is listed as skipped with the reason

### Requirement: Laptop metrics
The laptop workload SHALL report `laptop.open_us` (fork until the agent
opened its session), `laptop.suspend_us`, `laptop.resume_us` (lazy resume
until runnable), `workload.agent_turn_us` (a user message until the agent
asked the model, got its answer and ran its tool), `laptop.resume_turn_us`
(the same right after a resume) and `laptop.memory_bytes` (memory the
template and the 50 agents hold, snapshots included).

#### Scenario: Metrics present
- **WHEN** the laptop workload runs on a VMM with a network card
- **THEN** the results contain each of these metrics for that VMM

### Requirement: Idle cost on a laptop
Over a window in which every agent waits, the laptop workload SHALL report
`laptop.idle_wakeups_per_s` (returns of the guest's CPUs from waiting for
an interrupt, per second) and `laptop.idle_host_cpu_pct` (CPU time of
the VMM process on the host over wall time, read from `/proc`).

#### Scenario: Idle window
- **WHEN** the guest prints the marks that open and close its idle window
- **THEN** the host reads the VMM's CPU time at each and reports both metrics

### Requirement: Server workload
`cargo xtask bench` SHALL run a server workload on every VMM: up to 10,000
cells forked from `worker` templates in a fixed mix (computing, file I/O,
pairs of cells joined by a channel from the host), each running one
operation per period, while the host suspends and resumes one worker and
forks one at a constant rate. Fewer cells than the target SHALL be made
only when memory or the kernel's tables run short, with that reason in
the output. Every worker SHALL end with status 0.

#### Scenario: Ten thousand cells
- **WHEN** `cargo xtask bench --workload server` runs on QEMU `microvm` with 1 GiB of memory
- **THEN** 10,000 workers run and each exits with 0

#### Scenario: A worker fails
- **WHEN** a worker ends with a status other than 0 or a fault
- **THEN** the run fails and names the worker and what it printed

### Requirement: Server metrics
The server workload SHALL report `density.cells` (cells made),
`density.ops_per_s`, `density.cell_bytes`, and the 50th, 99th and 99.9th
percentiles of scheduling latency (joined a run queue to running,
`density.sched_*_us`), wake-up latency (deadline or socket change to
running, `density.wake_*_us`) and system-call latency
(`density.syscall_*_ns`).

#### Scenario: Metrics present
- **WHEN** the server workload runs
- **THEN** the results contain `density.cells`, `density.wake_p99_us` and the other server metrics for that VMM

### Requirement: Clean failure when memory runs out
After the server workload, the kernel SHALL fork idle cells until it
refuses one and report how many it held (`density.oom_cells`). Then
spawning from an executable SHALL fail with an out-of-memory error,
forking a live cell and an eager resume SHALL be refused, a cell mapping
memory SHALL receive `ENOMEM`, and the kernel SHALL NOT panic; once every
cell ended, every frame and heap allocation SHALL be back. A run in which
any of this does not hold SHALL fail the benchmark.

#### Scenario: Memory full of cells
- **WHEN** the server workload's out-of-memory push runs
- **THEN** each refusal happens, `hog` prints `exhausted`, nothing leaks, and the benchmark succeeds

#### Scenario: Unclean failure
- **WHEN** the out-of-memory line reports a refusal that did not happen or leaked bytes
- **THEN** `cargo xtask bench` fails and prints that line

### Requirement: Long workloads weekly
`cargo xtask bench --soak` SHALL run the long versions of the workloads
(the server load for 10 minutes, a 60-second laptop idle window), and a
scheduled weekly CI job SHALL run them and publish the results.

#### Scenario: Soak
- **WHEN** the weekly workflow runs
- **THEN** it runs `bench --workload server --soak` and `bench --workload laptop --soak` and publishes their results

### Requirement: Metrics where more is better
For `density.cells`, `density.ops_per_s` and `density.oom_cells`, higher
SHALL be better: `cargo xtask bench --check` SHALL fail when the baseline
exceeds the value by more than the metric's threshold.

#### Scenario: Fewer cells
- **WHEN** `density.cells` drops more than 1 % below its baseline
- **THEN** `cargo xtask bench --check` fails and names the metric

### Requirement: Dynamic linking metrics
`cargo xtask bench` SHALL report, for every VMM that measures cells, the
time to start the dynamically linked `hello` from the cell's files and run
it to its exit (`workload.dynamic_run_us`), and the time for the same
program forked from a template frozen once its interpreter has started it
(`workload.dynamic_template_us`), to compare with a static `hello`
(`cell.run_us`).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `workload.dynamic_run_us` and `workload.dynamic_template_us` for guest `rhizo`

### Requirement: Dynamic linking on Linux
`cargo xtask bench` SHALL report the time to spawn the same dynamically
linked `hello`, with the same interpreter and `libc`, as a Linux process
until it exits, in the comparison's Firecracker guest and on the host
(`workload.dynamic_run_us` for guest `linux-process`).

#### Scenario: Linux process
- **WHEN** `cargo xtask bench` runs where Firecracker can boot the reference Linux guest
- **THEN** the results contain `workload.dynamic_run_us` for guest `linux-process` and VMM `firecracker`

### Requirement: Missing figures fail the gate
`cargo xtask bench --check` SHALL fail when a gated metric stored in the
baseline for a VMM was not measured although that VMM produced other
figures in the run, naming the metric and the skipped steps with their
reasons.

#### Scenario: Cell benchmark crashed
- **WHEN** the cell benchmark VM crashes on a VMM and its figures are skipped
- **THEN** the gate fails, naming each missing metric and the crash

#### Scenario: VMM not run
- **WHEN** a run measures only some VMMs
- **THEN** figures of the VMMs it did not run are not reported missing

### Requirement: Room for the fork benchmark
The cell benchmark VM SHALL have enough memory for a 50 MiB cell and a
child that writes every page of it, beside the kernel image with every
benchmark program.

#### Scenario: Fork of a 50 MiB cell
- **WHEN** the cell benchmarks run on any VMM
- **THEN** the fork benchmark's child exits successfully and the fork figures are measured

### Requirement: Agent metrics
`cargo xtask bench` SHALL report, where the CPython agent can run, one of
its turns as the agent times it, the first left out
(`workload.agent_cpython_turn_us`) and its part spent on the model's answer
(`workload.agent_cpython_model_us`), a suspend plus eager resume between two turns
(`workload.agent_suspend_resume_us`) and a fork from its decision point
until its three branches run (`workload.agent_fork_us`); elsewhere it SHALL
list them as skipped with the reason.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on Firecracker with KVM and CPython built
- **THEN** the results contain `workload.agent_cpython_turn_us`, `workload.agent_suspend_resume_us` and `workload.agent_fork_us` for guest `rhizo` on `firecracker`

#### Scenario: No model server
- **WHEN** the VMM gives the kernel no network card
- **THEN** the agent metrics are listed as skipped with the reason

### Requirement: Control-plane metrics
`cargo xtask bench` SHALL report, on every VMM it measures, the round trip
of a `list` request from the host through a control kernel and back
(`control.roundtrip_us`), and the host-measured time of `run`, `suspend`,
`resume`, `fork` and `kill` on an idle cell (`control.run_us`,
`control.suspend_us`, `control.resume_us`, `control.fork_us`,
`control.kill_us`); a VMM where the control kernel cannot run SHALL be
listed as skipped with the reason.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on QEMU `microvm`
- **THEN** the results contain `control.roundtrip_us` and the five operation times for guest `rhizo` on `qemu-microvm`

### Requirement: AArch64 instruction gate in CI
Every full CI run (spec `developer-feedback`) SHALL count the AArch64 kernel's benchmarks in retired instructions under QEMU with
`-icount` (`cargo xtask bench --icount-only`) on a GitHub-hosted ARM64
runner, and SHALL fail when a gated count is worse than its baseline in
the `ci-arm` environment by more than the instructions threshold. The
results SHALL be published under annotation titles distinct from the
x86_64 job's.

#### Scenario: AArch64-only regression
- **WHEN** a pull request adds more than 2 % of instructions to a gated operation on AArch64 only
- **THEN** the AArch64 instruction-count CI job fails naming the `qemu-virt-icount` metric

#### Scenario: Same operations on both architectures
- **WHEN** the AArch64 kernel runs under `-icount` with performance counters in the guest
- **THEN** the results hold the fork benchmarks too, counted with the clock where no counter pass covers them

### Requirement: Both architectures in the README
`cargo xtask bench --readme` SHALL accept several results files and merge
them, refusing a metric present in more than one. When AArch64 instruction
counts are present, the README section SHALL show them next to x86_64's;
without them the section SHALL be unchanged.

#### Scenario: Merged results
- **WHEN** `cargo xtask bench --from x86_64.json --from aarch64.json --readme` runs
- **THEN** the README section holds a table of instructions per operation with an x86_64 and an AArch64 column

### Requirement: Interactive turn metric
`cargo xtask bench` SHALL report, on every VMM where the control kernel
runs and CPython is built, `chat.turn_us`: the Rhizo side of one
interactive turn of the chat agent against the host's fake model, from the
host's `input` request until the agent's answer is read back, less the
time the agent waited for the model.

#### Scenario: Metric present
- **WHEN** `cargo xtask bench` runs on QEMU `microvm` with CPython built
- **THEN** the results contain `chat.turn_us` for guest `rhizo` on `qemu-microvm`

### Requirement: System-call scaling metric
The 4-vCPU `bench-cell` boot SHALL report `cell.syscall_scaling_pct`: the
time of four `piper` cells per CPU (each writing and reading a byte
through its pipe 20,000 times) run on every CPU, times the number of
CPUs, over their time run on one CPU after the other, in percent (100 is
perfect scaling).

#### Scenario: Metric present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.syscall_scaling_pct`

### Requirement: Timer accuracy metric
The 4-vCPU boot of `cargo xtask bench` SHALL report `cell.timer_error_us`:
on each secondary CPU, the median of five 10 ms waits on that CPU's own
timer, its distance from 10 ms by the counter, the worst CPU's.

#### Scenario: Metric present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.timer_error_us`

### Requirement: Node.js workload metrics
Where Node.js is packed, `cargo xtask bench` SHALL report the time for a
Node.js cell (`--jitless`) to answer one agent request started cold from
its files (`workload.node_cold_us`: interpreter, start-up, warm-up, answer,
exit) and forked from a template frozen after the warm-up
(`workload.node_warm_us`), for every VMM that measures cells, from a
kernel and VM of their own; `--workload node` SHALL measure them alone.
Where it is not packed, they SHALL be listed as skipped with the reason.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs with `RHIZO_NODE` set
- **THEN** the results contain `workload.node_cold_us` and `workload.node_warm_us` for guest `rhizo`

#### Scenario: Not packed
- **WHEN** `cargo xtask bench` runs without `RHIZO_NODE`
- **THEN** `workload.node_*` is listed as skipped with the reason

### Requirement: Wasted wake-up metric
The server workload SHALL report `density.wasted_wakeups_pct`: of the cells
woken from the waiting set by a socket change during the load, the share,
in percent, whose next system call waited on descriptors again. Lower is
better.

#### Scenario: Metric present
- **WHEN** the server workload runs
- **THEN** the results contain `density.wasted_wakeups_pct` for that VMM, computed from the `io_woken` and `io_wasted` counts of its result line

### Requirement: Server latencies after the start
The server workload's scheduling and wake-up latencies SHALL count from the
first moment after its load starts at which no cell runs or waits for a
CPU: before it, the workers made ahead of the load all run for the first
time. A load that never reaches such a moment SHALL count them from its
start. The breakdown line SHALL report when that moment came as
`settle_ns` (0: never).

#### Scenario: Cells runnable at the start
- **WHEN** counting starts with a cell that yields 2,000 times, then four cells that sleep 250 ms start
- **THEN** the yields are not counted, and the four wake-ups and their scheduling are, with once more for each time one of the four is preempted and queues again

#### Scenario: Counting from the start
- **WHEN** the same cells run without waiting for that moment
- **THEN** the yields are counted too

### Requirement: Server tail latencies are gated
The `ci` baseline SHALL include `density.sched_p99_us` and
`density.wake_p99_us` for every VMM that runs the server workload, so the
benchmark run on main fails when a change makes them slower beyond the
timing threshold.

#### Scenario: A longer wake-up tail
- **WHEN** a change makes `density.wake_p99_us` slower than its `ci` baseline by more than the timing threshold
- **THEN** `cargo xtask bench --env ci --check` fails and names the metric

### Requirement: numpy metrics
`cargo xtask bench` SHALL report, for every VMM that measures cells and
where the packages are built, the time to start the packages' CPython from
the cell's files, import numpy, compute and exit
(`workload.numpy_cold_us`), and the time for the same computation in a
cell forked from a template frozen once numpy was imported
(`workload.numpy_warm_us`).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs with `RHIZO_CPYTHON_SRC` set, natively, on a VMM where the counter frequency is known
- **THEN** the results contain `workload.numpy_cold_us` and `workload.numpy_warm_us` for guest `rhizo`

### Requirement: KPTI metrics
`cargo xtask bench` SHALL report `cell.syscall_ns`, the round trip of the
cheapest system call (`getpid`) measured by a cell, in the kernel's
default mode, and the cost of KPTI forced on: `cell.syscall_kpti_ns`,
`cell.switch_kpti_ns` (as `cell.switch_ns`) and `cell.run_kpti_us` (as
`cell.run_us`), for every VMM that measures cells.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel where the counter frequency is known
- **THEN** the results contain `cell.syscall_ns`, `cell.syscall_kpti_ns`, `cell.switch_kpti_ns` and `cell.run_kpti_us`

### Requirement: Node.js template frozen in its pause
The template behind `workload.node_warm_us` SHALL be frozen once all its
threads wait in the pause after the warm-up, so that every VMM measures
forks of the same state, and the pause SHALL be over before the first
fork.

#### Scenario: Forks do not wait for the pause
- **WHEN** `workload.node_warm_us` is measured
- **THEN** no fork waits for the script's 50 ms pause after `warm`, and the figure is below `workload.node_cold_us`

### Requirement: Node.js JIT metrics
Where Node.js is packed, `cargo xtask bench` SHALL report the times of
`workload.node_cold_us` and `workload.node_warm_us` measured the same way
with V8's JIT (`workload.node_jit_cold_us`, `workload.node_jit_warm_us`),
and the write-or-execute pages made running by a fault in
one cold run with the JIT (`workload.node_jit_flips`), from the same
kernel; where it is not packed, they SHALL be listed as skipped with the
reason.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench --workload node` runs with `RHIZO_NODE` set
- **THEN** the results contain `workload.node_jit_cold_us`, `workload.node_jit_warm_us` and `workload.node_jit_flips` for guest `rhizo`, next to the `--jitless` figures

#### Scenario: Not packed
- **WHEN** `cargo xtask bench` runs without `RHIZO_NODE`
- **THEN** `workload.node_jit_*` is listed as skipped with the reason

### Requirement: Server templates frozen asleep
The server workload SHALL freeze each `worker` template only once it
sleeps, so that every worker forked from it starts its operations at once.

#### Scenario: Four CPUs
- **WHEN** `cargo xtask --arch x86_64 bench --workload server --cpus 4` runs on QEMU `microvm`
- **THEN** 10,000 workers run on 4 vCPUs, each exits with 0, and the load ends on time

### Requirement: Server workload on several CPUs
The server VM SHALL have 1 virtual CPU, or the number `--cpus` gives (1 to
4) for a run that neither checks nor updates the baseline.

#### Scenario: Several CPUs against the baseline
- **WHEN** `cargo xtask bench --cpus 4 --check` runs
- **THEN** it is refused before anything runs

### Requirement: Snapshot file metrics
`cargo xtask bench` SHALL report on QEMU, with CPython built, for the chat
agent frozen into a template after one turn: the time to save it
(`snapshot.save_us`), its size (`snapshot.file_bytes`), the time to load it
as a template into a fresh VM (`snapshot.load_us`), and there the time
from a `fork` of it to its first answer (`snapshot.loaded_answer_us`) next
to that from a `run` of a new agent (`snapshot.cold_answer_us`).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on QEMU `microvm` with CPython built
- **THEN** the results contain the five snapshot file metrics for guest `rhizo` on `qemu-microvm`

### Requirement: Host operation stall metrics
The 4-vCPU `bench-cell` boot of `cargo xtask bench` SHALL report
`cell.host_op_stall_us`: the median, over rounds in which the host forks a
spinning cell, kills the child, and suspends and resumes the spinner from
the run's stop condition, of the longest time a running `progress` cell
went without running. It SHALL also report `cell.host_op_stall_stopped_us`,
the same with each round made between runs, for comparison.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.host_op_stall_us` and `cell.host_op_stall_stopped_us`

### Requirement: Host operations at the server's target
The server workload SHALL report the median time of the host's
operations made during its load, with every worker live:
`density.suspend_us` (suspending a worker), `density.fork_us` (forking a
computing worker) and `density.kill_us` (killing the previous fork).

#### Scenario: Metrics present
- **WHEN** the server workload runs
- **THEN** the results contain `density.suspend_us`, `density.fork_us` and `density.kill_us` for that VMM, from its breakdown line

### Requirement: Snapshot export and import metrics
`cargo xtask bench` SHALL report, from the cell benchmark, the time to
export the 8 MiB `ballast` snapshot to bytes with its checksum
(`cell.snapshot_export_us`) and the time to check and decode those bytes
(`cell.snapshot_import_us`), each the median of 7 rounds, on every VMM,
and counted in instructions under QEMU `-icount`.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on any VMM
- **THEN** the results contain `cell.snapshot_export_us` and `cell.snapshot_import_us` for guest `rhizo` on that VMM

#### Scenario: Counted under icount
- **WHEN** `cargo xtask bench --icount-only` runs
- **THEN** the results contain `cell.snapshot_export_insns` and `cell.snapshot_import_insns`

### Requirement: Full benchmark gate on main
Pushes to main, and a nightly scheduled run, SHALL run every benchmark
with the full gate in the `ci` environment: timings, and the metrics that
have no instruction count. A push SHALL NOT stop a run that started: it
waits for its end, and the newest one waiting runs next.

#### Scenario: Timing regression
- **WHEN** a change merged into main makes a timing metric worse than its `ci` threshold
- **THEN** the benchmark run on main fails naming the metric

### Requirement: Failing timing gate reported
When the benchmark gate fails on main or in the scheduled run, CI SHALL
open an issue, or comment on the open one, naming each failing metric, the
run, the runner (its class, CPU model and what its timings were compared
against), and the commits since the last successful benchmark run on main.
Only that reporting step SHALL have write access to issues.

#### Scenario: Regression on main
- **WHEN** the gate on main fails on `cell.fork_us/rhizo/firecracker`
- **THEN** the timing-gate issue names that metric, the runner's class and CPU model, links the run, and lists the commits since the last green benchmark run

#### Scenario: Runner of an unknown class
- **WHEN** a run on a runner whose class has no baselines is slower than the default baseline on any timing, but within 3 times the slowest known class, and passes every other check
- **THEN** the gate passes, prints `unknown runner class: <model>; timings checked against 3 times the slowest known class`, and no issue is opened or commented on

### Requirement: FP switch metric
`cargo xtask bench` SHALL report `cell.switch_fp_ns`: the time per switch
between two cells that yield to each other while holding values in every
FP/SIMD register (`fp_regs`), the run of both to their exit minus the same
run without yields, over the switches. Like every figure the kernel
times, it SHALL also be counted in instructions under `-icount`
(`cell.switch_fp_insns`) and by the guest's PMU where there is one.

#### Scenario: Metric present
- **WHEN** `cargo xtask bench` runs
- **THEN** the results contain `cell.switch_fp_ns` for guest `rhizo` on each VMM, and `cell.switch_fp_insns` on the `-icount` VMM

### Requirement: Control path to first output
`cargo xtask bench` SHALL report, on every VMM where the control kernel
runs, the host-measured time from writing a request that starts a cell to
reading the first byte of that cell's output: `run` of `hello`
(`control.spawn_to_first_output_us`) and `fork` of a template frozen in
its sleep (`control.fork_to_first_output_us`), each the median of 20.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on QEMU `microvm`
- **THEN** the results contain `control.spawn_to_first_output_us` and `control.fork_to_first_output_us` for guest `rhizo` on `qemu-microvm`

### Requirement: Control path breakdown
With those metrics `cargo xtask bench` SHALL report, ungated, where the
time goes: each start's reply round trip, the kernel's time for it and the
output watch; the kernel's time for a `list`; the control channel's cost
per byte into and out of the VM (`serial_in_ns_per_byte`,
`serial_out_ns_per_byte`, over the socket device where the VM has one);
and a `list` round trip after 300 ms of quiet (`breakdown.control.*`).

#### Scenario: Breakdown present
- **WHEN** `cargo xtask bench` runs on QEMU `microvm`
- **THEN** the results contain `breakdown.control.serial_in_ns_per_byte`, `breakdown.control.serial_out_ns_per_byte` and `breakdown.control.spawn_kernel_us`, none of them gated

### Requirement: Control plane measured alone
`cargo xtask bench --workload control` SHALL measure only the control
plane's figures, on the VMMs selected.

#### Scenario: Control alone
- **WHEN** `cargo xtask bench --workload control --vmm qemu-microvm` runs
- **THEN** its results hold the `control.` and `breakdown.control.` metrics of `qemu-microvm` and no boot or cell metric

### Requirement: WebAssembly workload metrics
`cargo xtask bench` SHALL report the time for the `wasm` cell to answer
its built-in request started cold from its executable
(`workload.wasm_cold_us`) and from a copy of a template frozen once its
module is instantiated (`workload.wasm_warm_us`), for every VMM that
measures cells, and both in instructions under `-icount` on both
architectures, gated in `ci` and `ci-arm`.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench --icount-only` runs on either architecture
- **THEN** the results contain `workload.wasm_cold_insns` and `workload.wasm_warm_insns` for guest `rhizo` on the `-icount` VMM

### Requirement: AArch64 resume figures in the CI gate
The AArch64 instruction-count CI job SHALL measure and gate, in `ci-arm`,
the loopback counts (`cell.pipe_rtt_insns`, `cell.loopback_rtt_insns`,
`cell.tcp_resume_insns`) and the snapshot counts (`cell.suspend_insns`,
`cell.resume_insns`, `cell.resume_eager_insns`,
`cell.resume_touch_insns`). The `bench-cell` kernel SHALL print them
before the language runtimes' figures, which the run's time limit cuts
off under emulation.

#### Scenario: Resume figures measured with the runtimes packed
- **WHEN** the AArch64 instruction-count CI job runs, with MicroPython and CPython in the kernel
- **THEN** its results hold `cell.resume_insns` and `cell.tcp_resume_insns` on `qemu-virt-icount`

#### Scenario: Resume regression on AArch64
- **WHEN** a pull request makes a lazy resume take more than 2 % more instructions on AArch64
- **THEN** the AArch64 instruction-count CI job fails naming `cell.resume_insns/rhizo/qemu-virt-icount`

### Requirement: Runner identity in the results
Every benchmark result SHALL record the machine that measured it: the
host CPU's model name, family, model, stepping and microcode, the number
of CPUs, whether KVM is available, whether a guest saw performance
counters, and the TSC frequency the host's kernel found at boot (unknown
where its log cannot be read). The `bench` workflow SHALL publish it as an
annotation.

#### Scenario: Results name their runner
- **WHEN** `cargo xtask bench --output bench-results.json` runs
- **THEN** `bench-results.json` holds a `runner` object with the CPU's model name, family, model, stepping, microcode, the CPU count, KVM, guest PMU and TSC frequency

#### Scenario: Results stored before runners were recorded
- **WHEN** stored results without a `runner` are given to `cargo xtask bench --from`
- **THEN** they load, and their class is unknown

### Requirement: Runner class
A runner's class SHALL be its CPU model name in lower case, with `(R)` and
`(TM)` dropped and every run of characters other than ASCII letters and
digits replaced by one `-`, and the results SHALL carry it with the
runner.

#### Scenario: Class of a model name
- **WHEN** the benchmarks run on a host whose CPU is `Intel(R) Xeon(R) Platinum 8370C CPU @ 2.80GHz`
- **THEN** the results' runner class is `intel-xeon-platinum-8370c-cpu-2-80ghz`

### Requirement: Timing gate per runner class
The baseline SHALL be able to hold, per environment, timing baselines of
a runner class (`classes.<env>.<class>.<metric>`). The gate SHALL compare
a run's timings with the values of its own class where the class has
them, and with the default values of the environment otherwise.
Deterministic metrics and instruction counts under `-icount` SHALL always
be compared with the default.

#### Scenario: A slow class within its own baselines
- **WHEN** a run on class `z` measures `cell.fork_with_files_us/rhizo/qemu-microvm` at 0.9 µs, the default baseline is 0.4 µs and class `z`'s is 0.66 µs
- **THEN** that metric passes the `ci` gate (+36 % on its class)

#### Scenario: A regression on a slow class
- **WHEN** the same run measures 1.4 µs
- **THEN** the gate fails naming the metric and runner class `z`

#### Scenario: Instruction counts ignore the class
- **WHEN** a run on class `z` counts more instructions under `-icount` than the default threshold allows
- **THEN** the gate fails whatever class `z` holds

### Requirement: Unknown runner class
In an environment that holds runner classes, a run whose class has no
baselines SHALL NOT gate its timings against any one class's values: it
SHALL record them in its results and the gate SHALL say so. Its
deterministic metrics, instruction counts and missing metrics SHALL
still be gated. An environment that holds no runner classes SHALL gate
timings against its default baseline.

#### Scenario: Unknown class
- **WHEN** a run's CPU model has no baselines of its own, or its results do not name the runner
- **THEN** its timings are checked only against 3 times the slowest known class and the gate prints `unknown runner class: <model>; timings checked against 3 times the slowest known class` (`not recorded` for the model when the results do not name the runner)

#### Scenario: Other checks of an unknown class
- **WHEN** a run of an unknown class counts more instructions under `-icount` than the default threshold allows, or lacks a metric of the baseline
- **THEN** the gate fails naming that metric

#### Scenario: An environment without classes
- **WHEN** a run under `dedicated`, which holds no runner classes, is slower than its threshold on a timing
- **THEN** the gate fails naming that metric

### Requirement: Runner-class baselines hold timings only
A class SHALL hold only timings that the default baseline of the
environment also has, and the gate SHALL fail on any other entry of a
class.

#### Scenario: A class may not loosen other gates
- **WHEN** a class holds an `-icount` count, a deterministic metric, or a metric that the default baseline lacks
- **THEN** `cargo xtask bench --check` fails naming each such entry

### Requirement: New runner classes are explicit
Runner-class baselines SHALL change only through a reviewed baseline
change. The gate SHALL never add or raise them by itself.
`cargo xtask bench --update-baseline --class <c>` SHALL only create the
baselines of a class that has none. It SHALL take them from results
measured on class `<c>`, and only the timings the default baseline has.
It SHALL refuse results from another class and SHALL refuse a class that
already has baselines.

#### Scenario: Creating a class
- **WHEN** `cargo xtask bench --from results.json --env ci --update-baseline --class c` runs with results measured on class `c`, which has no baselines
- **THEN** `classes.ci.c` holds those results' timings that `environments.ci` has, and nothing else changes

#### Scenario: Changing an existing class
- **WHEN** the same command runs for a class that already has baselines, or with results measured on another class
- **THEN** it fails and the baseline file is unchanged

### Requirement: Host operations among many grants
The cell benchmark SHALL report the median time of four host operations
on an `idle` cell holding a cell handle and a channel end while 4,000
grants it has nothing to do with exist: forking it into one copy
(`cell.crowded_fork_us`), killing that copy (`cell.crowded_kill_us`),
suspending it (`cell.crowded_suspend_us`) and resuming it lazily
(`cell.crowded_resume_us`).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain the four `cell.crowded_*_us` metrics for that VMM

### Requirement: Crowded host operations counted on both architectures
The cell benchmark SHALL print the four host operations among many grants
before the language runtimes, so that the instruction counts of both
architectures, the AArch64 job's included, hold them.

#### Scenario: Counted on both architectures
- **WHEN** `cargo xtask --arch aarch64 bench --icount-only` and `cargo xtask --arch x86_64 bench --icount-only` run
- **THEN** each result holds `cell.crowded_fork_insns`, `cell.crowded_kill_insns`, `cell.crowded_suspend_insns` and `cell.crowded_resume_insns` on its `-icount` VMM

### Requirement: Server workers keep their schedule
Each worker of the server workload SHALL run its operations one period
apart from its first, which comes at a random point of its first period:
an operation that waits for a CPU SHALL NOT move the times of the next,
and those whose times passed meanwhile run at once.

#### Scenario: A late worker
- **WHEN** a `worker` running 1 s of 100 ms periods is kept from running from 300 to 550 ms after its wake
- **THEN** it exits with 0 after 9 or 10 operations, not 8

### Requirement: Ends and moves among many grants
The cell benchmark SHALL report, among the grants and endpoint sockets of
the host operations among many grants, the median time of killing an
`idle` cell that holds one end of a channel (`cell.crowded_end_us`) and
of moving an `idle` child that holds a handle between two parents of its
domain (`cell.crowded_move_us`), printed with them before the language
runtimes so that the instruction counts of both architectures hold
`cell.crowded_end_insns` and `cell.crowded_move_insns`.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs on a VMM where the counter frequency is known
- **THEN** the results contain `cell.crowded_end_us` and `cell.crowded_move_us` for that VMM

#### Scenario: Counted on both architectures
- **WHEN** `cargo xtask --arch aarch64 bench --icount-only` and `cargo xtask --arch x86_64 bench --icount-only` run
- **THEN** each result holds `cell.crowded_end_insns` and `cell.crowded_move_insns` on its `-icount` VMM

### Requirement: Server workload under instruction counting
The server workload SHALL finish under `--accel icount` (QEMU
`-icount shift=0,sleep=off`) on both architectures: on AArch64 the
kernel SHALL wait for its timer while idle without leaving QEMU's
virtual timer as the only timer QEMU keeps (design D2 of
`density-tail`).

#### Scenario: AArch64 under instruction counting
- **WHEN** `cargo xtask --arch aarch64 bench --workload server --accel icount --cells 4000` runs on `qemu-virt`
- **THEN** the load finishes within the run's timeout and the results contain `density.wake_p99_us` for `qemu-virt`

#### Scenario: x86_64 under instruction counting
- **WHEN** `cargo xtask --arch x86_64 bench --workload server --accel icount --cells 4000` runs on `qemu-microvm`
- **THEN** the load finishes within the run's timeout and the results contain `density.wake_p99_us` for `qemu-microvm`

### Requirement: Containment metrics
`cargo xtask bench` SHALL report `net.egress_check_insns` (one egress
check against 16 rules), `net.tcp_rtt_us` with such a policy next to the
figure without (`net.tcp_rtt_rules_us`), `covert.cpu_bps` (a
CPU-contention channel between two domains on one CPU) and
`covert.cpu_sets_bps` (the same with an exclusive CPU set each), reported
and never gated, and `cell.parallel_us` with exclusive CPU sets next to
the figure without (`cell.parallel_sets_us`).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel with 4 vCPUs
- **THEN** the results contain `net.egress_check_insns`, `covert.cpu_bps`, `covert.cpu_sets_bps` and `cell.parallel_sets_us`, and the gated metrics of system calls, switches, forks and loopback are within their thresholds

### Requirement: Fairness metrics
`cargo xtask bench` SHALL report `sched.domain_share_pct`, the CPU share
of a domain of one spinning cell next to a domain of 16 on one CPU with
equal weights, reported and not gated, while `cell.switch_ns`,
`cell.parallel_us` and `cell.scaling_pct` with one domain stay within
their thresholds.

#### Scenario: Metric present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel
- **THEN** the results contain `sched.domain_share_pct`, and the gated switch and parallel metrics pass

### Requirement: Channel metrics
`cargo xtask bench` SHALL report `cell.channel_rtt_us` (two cells
exchanging a 64-byte message over a channel, per round trip),
`cell.handle_pass_us` (a handle sent and received) and `cell.revoke_us`
(revoking a grant with 100 derived), as robust cell figures.

#### Scenario: Channel between cells
- **WHEN** the channel metrics are measured
- **THEN** `cell.channel_rtt_us` is reported and is not above the last two-cell `cell.loopback_rtt_us` of the baseline before this change

### Requirement: View and child metrics
`cargo xtask bench` SHALL report `cell.view_grant_us` (a snapshot view of
a 16 MiB tree), `cell.view_read_us` (1 MiB read through a live view,
against the cell's own files), `cell.grant_us` (a grant with its exposure
check in a domain of 64 cells) and `cell.child_spawn_us` (a cell forking a
child through its kernel endpoint, to the child's exit).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel
- **THEN** the results contain the four metrics

### Requirement: Learned timing gates per runner class
A known runner class MAY hold a gate per metric name
(`class_gates.<env>.<class>.<name>`, a percentage). For each such name
not in `ungated`, the gate SHALL take the geometric mean, over the VMMs
that both the run and the class measured, of the run's value divided by
the class's (the inverse where higher is better), and SHALL fail when it
is more than that percentage worse. The per-metric timing threshold SHALL
still apply.

#### Scenario: A regression across the VMMs
- **WHEN** class `z` holds a 6 % gate for `cell.fork_us` and a run on `z` measures it 10 % slower than `z`'s values on every VMM
- **THEN** the gate fails naming `cell.fork_us` and runner class `z`

#### Scenario: Noise on one VMM
- **WHEN** the same run measures it 10 % slower on one of three VMMs and as fast as `z` on the others
- **THEN** that gate passes (3.2 % worse over the VMMs)

### Requirement: Valid learned gates
The check SHALL fail on a learned gate whose metric name the class holds
no timing of, or whose value is not a percentage below the environment's
timing threshold.

#### Scenario: An invalid gate
- **WHEN** class `z` holds a gate of 150 % under `ci`, or a gate for a metric it has no timing of
- **THEN** `cargo xtask bench --check` fails naming that gate

### Requirement: Learning a runner class
`cargo xtask bench --env <env> --learn-class <c>` SHALL replace a class
with what it learns from at least five runs on it (one `--from` each):
the median over the runs of each default timing that no run measured
worse than that median by more than the timing threshold, and per gated
metric name a gate of twice the spread of its geometric mean ratio over
the runs, at least 5 %, rounded up, kept only below that threshold.

#### Scenario: Learning a class
- **WHEN** `cargo xtask bench --env ci --learn-class c` runs with five `--from` runs measured on class `c`
- **THEN** `classes.ci.c` holds the medians of those runs' timings that `environments.ci` has, and `class_gates.ci.c` the learned gates, replacing what the class held

#### Scenario: A timing too noisy for its class
- **WHEN** one of those runs measured a timing more than the `ci` timing threshold worse than the median of the runs
- **THEN** `classes.ci.c` leaves that timing out, and the class's runs are gated on it against `environments.ci`

#### Scenario: Learning from too few runs or another class
- **WHEN** it runs with four runs, or with a run measured on another class
- **THEN** it fails and the baseline file is unchanged

### Requirement: Incremental suspend metrics
`cargo xtask bench` SHALL report, for an agent holding 8 MiB that is
suspended, resumed and sent one request, the time of its second suspend
(`cell.suspend_diff_us`) and that snapshot's diff size
(`cell.suspend_diff_bytes`, deterministic: its heap bytes plus the bytes
of the pages it copied), on both architectures.

#### Scenario: Diff size deterministic
- **WHEN** `cargo xtask bench` runs twice on the same commit and architecture
- **THEN** `cell.suspend_diff_bytes` is the same both times, below 64 KiB

### Requirement: Module metrics
`cargo xtask bench` SHALL report `module.add_us` and
`module.add_numpy_us` (from an add request to the module's first reply,
for `python` and `numpy`), `module.extra_bytes` (memory of each extra idle
module child), `module.file_bytes` and `module.full_file_bytes` (a
`python+numpy` delta file against a full one), `chat.static_bytes` and
`chat.static_turn_us` (the static chat agent against the CPython one).

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs with CPython built
- **THEN** the results contain these metrics, and no gated metric of system calls, switches, forks or the network regressed

### Requirement: Copy-on-write of a 2 MiB page metric
`cargo xtask bench` SHALL report `cell.large_write_bytes`, deterministic:
the memory a copy of a template holding 8 MiB in 2 MiB pages takes from
its spawn until it has written one byte of them.

#### Scenario: Metric present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel on a VMM where the counter frequency is known
- **THEN** the results contain `cell.large_write_bytes`, below 64 KiB

### Requirement: Laptop template frozen asleep
The laptop workload SHALL freeze its `agent` template only once it
sleeps, so that every agent opened from it opens its session at once.

#### Scenario: Under emulation
- **WHEN** `cargo xtask --arch x86_64 bench --workload laptop` runs on QEMU TCG
- **THEN** every agent opens and the `rhizo-laptop` line is printed, whenever the template's slice ends

### Requirement: Unknown runner class far slower than every known one
For a run whose class has no baselines, the gate SHALL fail each gated
timing name whose values, in the geometric mean over its VMMs, are more
than 3 times the slowest value any known class holds for it (the
default's or a class's, inverted where higher is better).

#### Scenario: Far slower than every known class
- **WHEN** a run of an unknown class takes `cell.suspend_us` more than 3 times the slowest known class's value, in the geometric mean over its VMMs
- **THEN** the gate fails naming `cell.suspend_us`, the run's CPU model and the ratio

#### Scenario: Slower than the default only
- **WHEN** a run of an unknown class takes `cell.fork_us` twice the default on one VMM and the slowest class's value on the others
- **THEN** the gate does not fail on `cell.fork_us`

### Requirement: One VMM of an unknown runner class far slower than every known one
For a run whose class has no baselines, the gate SHALL fail each gated
timing key (one metric on one VMM) whose value is more than 6 times the
slowest value any known class holds for that key (the default's or a
class's, inverted where higher is better), naming the key.

#### Scenario: One VMM far slower
- **WHEN** a run of an unknown class takes `cell.snapshot_export_us` 14 times the slowest known class's value on Firecracker and about the same on the other VMMs
- **THEN** the gate fails naming `cell.snapshot_export_us/rhizo/firecracker`

#### Scenario: One VMM somewhat slower
- **WHEN** a run of an unknown class takes `cell.fork_us` 6 times the slowest known class's value on one VMM, or less
- **THEN** the gate does not fail on that key

### Requirement: The cost of an opening
`cargo xtask bench` SHALL report `net.egress_opened_insns`: one egress check of
a destination the deny floor holds, which the cell's one rule opens for it.

#### Scenario: Metric present
- **WHEN** `cargo xtask bench --icount-only` runs
- **THEN** the results contain `net.egress_opened_insns` beside `net.egress_check_insns`

### Requirement: Volume metrics
`cargo xtask bench` SHALL report `volume.hit_insns` (a cached 4 KiB
read), `volume.read_us` (one from disk), `volume.fsync_us` (a 4 KiB write
and `fsync`), `volume.read_mib_s` and `volume.write_mib_s` (64 MiB in
order) and `volume.attach_ms`, on both architectures.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel with a disk
- **THEN** the results contain these metrics, and no gated metric of boot, system calls, switches, files in memory or forks regressed

### Requirement: Timed cell benchmarks run on pull requests
Every pull request that changes code SHALL run the timed cell benchmarks once
with KVM on one VMM (`cargo xtask bench --cells-only`), and SHALL fail when a
figure is not measured. It SHALL NOT compare the times with anything.

#### Scenario: Benchmark that no longer ends
- **WHEN** a pull request makes a benchmark that only timed runs reach panic
- **THEN** the CI run for that pull request fails, naming the figures that were not measured and showing the kernel's output

#### Scenario: Slow runner
- **WHEN** every figure is measured, at any speed
- **THEN** `cargo xtask bench --cells-only` succeeds

### Requirement: Laptop turn stalls reported
The laptop workload SHALL report, for its turns and for its resumed
turns, the number of turns over 1 ms, the longest turn, and the longest
time a timed wait of any CPU ended after its deadline during that
phase. `cargo xtask bench` SHALL publish them as
`breakdown.laptop.turn_slow_turns`, `breakdown.laptop.turn_max_us`,
`breakdown.laptop.turn_wait_late_max_us` and the same with
`resume_turn` for the resumed turns, not gated.

#### Scenario: A stalled phase
- **WHEN** a boot of the laptop workload has 12 of its 20 turns over 1 ms
- **THEN** its line reports `turn_slow_turns=12`, and the published `breakdown.laptop.turn_slow_turns` for that VMM is the median over the boots

### Requirement: Chat turns split
`cargo xtask bench` SHALL publish, beside `chat.turn_us` and from the
same turns, `breakdown.chat.channel_us` (the host's time for a turn
less the time the agent reports for it) and `breakdown.chat.agent_us`
(the agent's time less the time it waited for the model), not gated.

#### Scenario: A slow boot
- **WHEN** a boot's chat turns take 1.6 ms on Cloud Hypervisor
- **THEN** the run's results show which of the two parts holds that time
