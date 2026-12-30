# Design: steady workload timings

## D1. The evidence (issue #259)

Every `bench` run on main from 50612812463 (2026-12-20 10:21Z) to
50729698498 (2026-12-21 04:40Z) whose `bench-results` artifact is still
kept: 33 runs, 13 of them on `intel-xeon-6975p-c`. Ratios are to the
class's values in `bench/baseline.json`, geometric mean over the four
VMMs, as the learned gate takes them.

`intel-xeon-6975p-c` (gates: `numpy_warm_us` 12 %, `node_warm_us` 5 %):

| Run | Commit | numpy_warm | node_warm | numpy_cold | density.suspend_us (µs, geometric mean) | cpython_warm |
|---|---|---|---|---|---|---|
| 50628873142 | 0adc0a1 | 1.087 | 1.009 | 1.044 | 24.7 | 1.011 |
| 50634674307 | d44efce | 1.014 | 1.005 | 1.004 | 25.1 | 0.999 |
| 50640315711 | e997e5e | **1.222** | **1.104** | 1.090 | 28.2 | 1.020 |
| 50648265810 | cef977a | 1.082 | 1.001 | 1.037 | 25.4 | 1.007 |
| 50662145156 | ad18808 | 1.069 | 1.011 | 1.034 | 24.7 | 1.015 |
| 50675122251 | 61bea61 | 1.103 | 1.044 | 1.031 | 25.5 | 0.993 |
| 50679294446 | a328915 | 1.014 | 0.999 | 1.017 | 23.9 | 1.009 |
| 50682078673 | 2aebef1 | 1.098 | 1.042 | 1.041 | 25.0 | 0.995 |
| 50693453719 | 55360bc | 1.018 | 0.995 | 1.006 | 23.6 | 1.003 |
| 50700183197 | 5fe9be3 | 0.997 | 0.995 | 0.987 | 23.7 | 0.994 |
| 50705954684 | 68db984 | 1.018 | 1.005 | 1.019 | 23.6 | 0.998 |
| 50711543387 | bf82d4f | **1.143** | **1.057** | 1.048 | 27.3 | 0.993 |
| 50725192674 | cab02c1 | **1.146** | 0.905 | 1.049 | 25.4 | 1.003 |

(`density.suspend_us` correlates 0.90 with `numpy_warm_us` over these
runs; divided by it, the standard deviation of `log(numpy_warm_us)` over
the runs falls from 0.058 to 0.026.)

- No step: the failing values (bold) alternate with passing ones on
  nearly identical code, and the only commit between the green run on
  1088e3f and the failing one on cab02c1 (#283) touches the CLI only.
- Within a run the three boots agree to 1 to 3 % (p90 against median),
  and all four VMMs move together: the factor belongs to the run.
- `cow-small-pages` (5ea52c1) made `node_warm_us` faster on every class
  (`intel-xeon-6975p-c` 0.905; `amd-epyc-7763` 1.35 to 1.41 against
  1.48 to 1.61 before; `amd-epyc-9v74` 1.07 against 1.23 to 1.34) and
  left `numpy_warm_us` where it was (`amd-epyc-9v74` 0.876 against
  0.874 to 0.881).

`workload.agent_turn_us` and `laptop.resume_turn_us` on Cloud
Hypervisor, per boot (turn / resumed turn, µs; the medians of 20 and 5
turns each boot prints):

| Run | Commit | Class | Boot 1 | Boot 2 | Boot 3 |
|---|---|---|---|---|---|
| 50666846936 | b165028 | amd-epyc-7763 | 497 / **1998** | **1990** / 493 | 606 / 614 |
| 50668569048 | 5f73ba7 | intel-xeon-platinum-8573c | 553 / 549 | 509 / 571 | 493 / **1932** |
| 50710204032 | fc262de | amd-epyc-7763 | **1520** / 490 | 492 / 499 | 610 / 665 |
| 50719026929 | b8d106d | amd-epyc-7763 | **1547** / 520 | 686 / 697 | **1996** / 504 |

The other 29 runs have no such boot on any VMM. The stalls come before
and after `cow-small-pages`, and never in both phases of one boot: a
phase of about 20 turns (some 30 ms) is slow as a whole, then the next
one is not. `chat.turn_us/rhizo/cloud-hypervisor` had its median or p90 at 1.0
to 2.0 ms (against 0.2 to 0.3 ms) in runs 50619604119, 50695559999,
50723458235 and 50648265810.

## D2. The runner's memory latency

`xtask`, before the first benchmark, allocates 256 MiB, links one
cache line of every 4 KiB page into a single random cycle (seeded, so
every run walks the same order), and times a million dependent loads,
median of 5 passes after one untimed, in nanoseconds per load (about
0.7 s in all). Every load misses the
caches and the TLB, as the large workloads' scattered accesses do, and
none of it depends on the kernel under test. It goes into `runner` as
`mem_latency_ns` (`null` under `--icount-only`, which records no
timings), and so
into the `bench-runner` annotation and the timing-gate issue.

The probe runs on the host (the runner VM), outside any guest, so no
change to the kernel can move it (decided by the coordinator on #289).

Rejected: dividing a gated timing by another gated timing measured in
the same run (`density.suspend_us` or `numpy_cold_us`, which already
explain half the spread). A kernel regression that slows both would
cancel itself out. No gate is divided by another gated metric.

## D3. Where a laptop turn's time goes on Cloud Hypervisor

The laptop line adds, for each phase (`turn`, `resume_turn`):
`<phase>_slow_turns` (turns over 1 ms), `<phase>_max_ns` (the longest
turn), and `<phase>_wait_late_max_ns`: during the phase, the longest
time a timed wait of any CPU (`idle_until`) ended after its deadline
(one `fetch_max` after each timed wait, compiled only into
`bench-cell` kernels: the idle path of every other kernel is unchanged). `xtask`
publishes them as `breakdown.laptop.<phase>_slow_turns`,
`breakdown.laptop.<phase>_max_us` and
`breakdown.laptop.<phase>_wait_late_max_us`, medians over the boots,
ungated like every breakdown.

A slow phase with `wait_late_max` near 1 to 2 ms means the guest's
wake-ups come late (the timer or the vCPU, on the host); one with
waits on time means the frames themselves come late (the device
thread of Cloud Hypervisor, or the host's network path).

## D4. What the follow-ups decide (decided by the coordinator on #289)

- Memory: a learned gate may compare values scaled by the run's
  `mem_latency_ns` only for metric names whose `log` (geometric mean
  over the VMMs) correlates with `log(mem_latency_ns)` at 0.8 or more
  over at least ten runs of that class, and the follow-up pull request
  carries that correlation table, per name and class. The gate keeps
  its width and loses the machine. If no name qualifies, the probe is
  removed and issue #259 says what was ruled out.
- Cloud Hypervisor: its own tasks. The breakdown of D3 comes first.
  If it shows late wake-ups (`wait_late_max` near the stall), the
  kernel's wait is fixed in a change of its own, with a test that fails
  before the fix. If the waits are on time and the frames come late,
  the follow-up says so with the numbers before any measurement
  change.
- Baselines: re-learning `workload.node_warm_us` on
  `intel-xeon-6975p-c` after `cow-small-pages` (about 10 % faster on
  every class, D1) is a separate baseline pull request, sequenced by
  the coordinator, not part of this change.

## D5. The chat turn split (decided by the coordinator on #259)

`chat.turn_us` on Cloud Hypervisor is bimodal on `amd-epyc-7763`
runners: 8 of 13 boots at 265–334 µs and 5 at 988–1656 µs, where
the same runner's Firecracker and QEMU figures stay at 248–288 µs. A
slow boot is slow on almost every turn (median 1656 µs, p90 1724 µs
on 1700d7c): a state of the boot, not the occasional stall of the
laptop's phases. The gate is neither widened nor re-learned to absorb
the two modes: the cause is looked for.

The figure leaves out the model's whole HTTP exchange, so the network
card is not in it. What is left is the control channel (Cloud
Hypervisor's vsock, both ways), waking the agent, and the agent's own
work. The agent already reports `agent_ns`, its own time for the turn,
so the host splits each turn at no cost to the guest:
`breakdown.chat.channel_us` (the host's time less `agent_ns`: the
channel both ways and the wake-up) and `breakdown.chat.agent_us`
(`agent_ns` less `model_ns`: the agent's own work). Both are medians
of the same 20 turns as `chat.turn_us`, and neither is gated. The
part that carries the extra millisecond on a slow boot says where to
look next: in the channel, Cloud Hypervisor's vsock device and the
kernel's look at it; in the agent, the guest's CPU, its clock and
timer, on that boot.

## D6. What the numbers said

From 140 runs of main, 51537708284 to 52710742317 (tables in issue #259).

- Memory: no gate may be scaled, so the probe is removed. Only
  `intel-xeon-6975p-c` has gates of its own, 54 metrics. Over its 27
  runs the highest correlation with the latency is 0.52, over the last
  ten 0.69, where D4 asks for 0.8. `workload.numpy_warm_us` is at -0.08
  and `workload.node_warm_us` at 0.23. The latency itself stays between
  47 and 52 ns there.
- Cloud Hypervisor: the kernel's waits do not end late enough to be the
  cause, so no wait is changed. In 110 of 280 phases the median boot had
  a turn over 1 ms; the longest took 1.1 to 2.7 ms and the longest late
  wait of the same phase at most 0.4 ms. In two of the 110 a single boot
  had a wait 1.5 and 2.1 ms late.
