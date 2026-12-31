# linux-abi

## ADDED Requirements

### Requirement: The realtime clock
The realtime clock of cells SHALL count from the time the VMM's command line
gives (`time=`, milliseconds since the Unix epoch), taken as the time when the
kernel is ready to run cells, at the rate of the monotonic clock. Without a
valid one it SHALL count from 0 at the boot. `rhizo up` SHALL give the host's
time.

#### Scenario: A cell of `rhizo up`
- **WHEN** a cell started by `rhizo run` reads `CLOCK_REALTIME` soon after `rhizo up`
- **THEN** it gets the host's time, late by no more than the VM took to start

#### Scenario: No time given
- **WHEN** a kernel boots without `time=`, as the in-kernel tests do
- **THEN** the realtime clock is the time since the boot
