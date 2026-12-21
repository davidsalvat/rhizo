# Spec Delta

## ADDED Requirements

### Requirement: Signals in snapshots
A snapshot (format version 19) SHALL hold each thread's signal mask,
pending signals, alternate stack and interrupted call, and the cell's
actions, pending and queued signals and timer as time left and
interval, only for cells and threads that have signal state. A
version-18 snapshot SHALL upgrade to one with no signal state. Decoding
SHALL refuse handlers outside the lower half, more than 64 queued
signals, signal numbers outside 1 to 64 and masks blocking `SIGKILL` or
`SIGSTOP`.

#### Scenario: Timer across a snapshot file
- **WHEN** a cell arms a 2 s `ITIMER_REAL`, is saved to a file 500 ms later, and the file is loaded in another VM
- **THEN** its `SIGALRM` arrives about 1.5 s after the load

#### Scenario: A version-18 file
- **WHEN** a snapshot file saved by a version-18 kernel is upgraded and loaded
- **THEN** the cell resumes with default actions, empty masks and no timer

#### Scenario: Forged handler
- **WHEN** a snapshot names a handler in the kernel half
- **THEN** decoding fails and no cell is created
