## ADDED Requirements

### Requirement: Runner memory latency
`cargo xtask bench` SHALL record in its results' `runner` the host's
memory latency (`mem_latency_ns`): the median over five passes of the
time per load of dependent loads that visit one cache line of every
4 KiB page of a 256 MiB buffer in a fixed pseudo-random order. It SHALL
be `null` where no timings are measured (`--icount-only`), and it SHALL
NOT be gated.

#### Scenario: Recorded with the runner
- **WHEN** `cargo xtask bench` measures timings
- **THEN** `bench-results.json` holds `runner.mem_latency_ns`, a positive number, and the `bench-runner` annotation of `bench.yml` shows it

#### Scenario: Results without it
- **WHEN** `--from` reads results recorded before this requirement
- **THEN** the gate treats the runner as before and does not fail for the missing field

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

