## ADDED Requirements

### Requirement: Comparison with Firecracker snapshots
`cargo xtask compare` SHALL measure, on one host with KVM and in one run,
the same agent program as a Rhizo cell and as the `/init` of a Linux
guest in Firecracker, at 16 MiB and 128 MiB of written state, every VM
with one vCPU and 512 MiB of memory, and write `compare-results.json`
(the shape of `bench`'s results, with the runner) and a Markdown table of
both sides and their ratio.

#### Scenario: Both sides measured
- **WHEN** `cargo xtask --arch x86_64 compare` runs on an x86_64 host with KVM
- **THEN** `compare-results.json` contains, for `16mib` and `128mib`, `compare.<MiB>mib.cold_us`, `request_us`, `suspend_us`, `snapshot_bytes`, `resume_us`, `fork_1_us`, `fork_10_us`, `fork_100_us`, `host_bytes_1`, `host_bytes_10` and `host_bytes_100` for guest `rhizo` and for guest `linux`, each with its median, 90th percentile and number of runs, and the Markdown table shows them

#### Scenario: Firecracker unavailable
- **WHEN** Firecracker cannot run on the host
- **THEN** Firecracker's side is listed as skipped with the reason and no Firecracker figure is reported

### Requirement: The same agent on both sides
The compared program SHALL be the same static executable on both sides:
it writes every word of its state, prints `agent-ready`, and answers
every line on its standard input with a digest reading one word of every
page of its state; a request reaches it on its standard input (the
cell's host input in Rhizo, the serial console in Firecracker), and a
measured operation ends when its answer has been read.

#### Scenario: Resumed state used
- **WHEN** a suspended agent is resumed on either side and answers
- **THEN** the answer carries the digest it would have given without the suspend, so every page of its state was brought back

#### Scenario: Native run
- **WHEN** the program runs on Linux with its standard input at end of file
- **THEN** it prints `agent-ready 1` and exits with status 0

### Requirement: Host memory at density
For N = 1, 10 and 100 copies of one saved agent that all answered,
`cargo xtask compare` SHALL report the host memory per instance: for
Firecracker the summed PSS of the N Firecracker processes divided by N,
for Rhizo the PSS of the one Firecracker process running the Rhizo VM
divided by N; and for Rhizo also the kernel's own memory per cell
(`cell_bytes_<N>`).

#### Scenario: Shared snapshot pages counted once
- **WHEN** 100 Firecracker processes restored the same snapshot and answered
- **THEN** the snapshot pages they only read count once in `host_bytes_100`, split across them

### Requirement: Diff snapshots
Where Firecracker takes diff snapshots, `cargo xtask compare` SHALL
report one taken on a VM with dirty-page tracking after a full snapshot,
a resume and one request: its time (`suspend_diff_us`) and the bytes its
sparse memory file holds (`diff_bytes`).

#### Scenario: Diff refused
- **WHEN** Firecracker refuses the diff snapshot
- **THEN** the diff figures are listed as skipped with Firecracker's answer, and the other figures are still reported

### Requirement: Snapshots through files on the host
`cargo xtask compare` SHALL also measure Rhizo's agent saved to a file on
the host and loaded back from it until it answers, through a control
kernel in the same VMM and shape (design D17), whole and as a diff after
one more request, and SHALL report Firecracker's full snapshot, diff
snapshot and restore under the same names.

#### Scenario: Same work on both sides
- **WHEN** `cargo xtask --arch x86_64 compare` runs on a host with KVM where the VM can have a network card
- **THEN** `compare-results.json` has `file_suspend_us`, `file_diff_us`, `file_resume_us`, `file_snapshot_bytes` and `file_diff_bytes` for guest `rhizo` and guest `linux`, and the loaded agent answered with the digest of the agent saved

#### Scenario: No network card
- **WHEN** the control kernel's VM cannot have a network card
- **THEN** these figures are listed as skipped with the reason, and the other figures are still reported

### Requirement: The agent in CPython
Where CPython is built, `cargo xtask compare` SHALL also measure the
comparison's agent written in Python (`cells/python/agent_state.py`) on
both sides, as a Rhizo cell of the static CPython and as the first
process of the Linux guest, through the C agent's operations, under the
names `compare.<MiB>mib.python.<operation>`.

#### Scenario: Same digests as the C agent
- **WHEN** the agent in CPython answers a request on either side
- **THEN** its digest equals the C agent's at the same size

#### Scenario: CPython not built
- **WHEN** `RHIZO_CPYTHON_SRC` is unset
- **THEN** the CPython agent's figures are listed as skipped with the reason, and the C agent's figures are still reported

### Requirement: The comparison is not a gate
The comparison SHALL run in its own workflow, weekly and on demand, on
`ubuntu-24.04` with KVM, publish `compare-results.json` and its table as
an artifact and in the run's summary, and SHALL neither fail on a figure
nor read or write `bench/baseline.json`.

#### Scenario: Slower than Firecracker
- **WHEN** a figure of Rhizo is worse than Firecracker's
- **THEN** the workflow still succeeds and the table shows the figure

### Requirement: Published method and results
`docs/comparison.md` SHALL hold the method of the comparison, the table
of one full run with its runner class and date, and a reading of it that
names where Rhizo is slower or larger than Firecracker as plainly as
where it is faster or smaller.

#### Scenario: Results updated
- **WHEN** a new full run replaces the published one
- **THEN** its table, runner class, date and reading replace the old ones together
