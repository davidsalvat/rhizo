# Spec Delta

## ADDED Requirements

### Requirement: Signals in snapshots
A snapshot (format version 22) SHALL hold each thread's signal mask,
pending signals, alternate stack and interrupted call, and the cell's
actions, pending and queued signals and timer as time left and
interval, only for cells and threads that have signal state; one of
the version before it SHALL upgrade to one with none. Saving a suspended
cell SHALL put the signals the host holds for it into the file.

#### Scenario: Timer across a snapshot file
- **WHEN** a cell arms a 2 s `ITIMER_REAL`, is saved to a file 500 ms later, and the file is loaded in another VM
- **THEN** its `SIGALRM` arrives about 1.5 s after the load

#### Scenario: An alarm due while suspended
- **WHEN** a cell waiting in `pause` for its `SIGALRM` is suspended until after the timer was due, and resumed
- **THEN** its handler runs once and `pause` returns `EINTR`

#### Scenario: A version-21 file
- **WHEN** a snapshot file saved by a version-21 kernel is upgraded and loaded
- **THEN** the cell resumes with default actions, empty masks and no timer

#### Scenario: A signal held while suspended, saved
- **WHEN** a suspended cell with a `SIGTERM` handler is sent `SIGTERM`, saved to a file, and the file is loaded
- **THEN** the loaded cell runs its handler once, and so does the suspended one when it is resumed

### Requirement: Signal state from a file is checked
Decoding a snapshot SHALL refuse handlers and alternate stacks outside
the lower half, actions on `SIGKILL` or `SIGSTOP`, masks blocking them,
more than 64 queued signals, signal numbers outside 1 to 64 and entries
of threads the snapshot does not have, and SHALL allocate nothing for a
count its bytes do not hold.

#### Scenario: Forged handler
- **WHEN** a snapshot names a handler in the kernel half
- **THEN** decoding fails and no cell is created

### Requirement: Cell handle descriptors in snapshots
A snapshot SHALL record a descriptor of a `/run/rhizo/cell` entry opened
with `O_PATH` by its label, and no authority with it: after a resume or
a load, `pidfd_send_signal` on it SHALL reach the cell whose handle the
cell then holds under that label, or fail with `ESRCH`. A label that is
no handle's label SHALL be refused.

#### Scenario: Suspended with a handle's descriptor
- **WHEN** a cell opens its handle's entry with `O_PATH`, is suspended and resumed, and signals through the descriptor
- **THEN** the signal reaches the handle's cell

#### Scenario: Loaded from a file
- **WHEN** the same cell is saved to a file and loaded
- **THEN** `pidfd_send_signal` on the descriptor fails with `ESRCH`
