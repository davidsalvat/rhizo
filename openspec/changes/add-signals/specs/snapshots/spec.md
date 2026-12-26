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

### Requirement: Memory of signal state across snapshots
A save without memory for the signals held SHALL be refused, and leave
the snapshot and those signals as they were. A resume or a copy without
memory for the cell's signal state SHALL be refused. A restored cell's
signal state SHALL count in its memory whatever its limit.

#### Scenario: Saved without memory
- **WHEN** a suspended cell the host holds a signal for is saved and no memory is left
- **THEN** the save is refused, and once there is memory the resumed cell gets the signal once

#### Scenario: Resumed at a limit it does not fit
- **WHEN** a cell with 64 signals queued is loaded with a memory limit below what it holds, and later takes them
- **THEN** its memory counts what a cell with a higher limit counts, before and after

#### Scenario: Suspended and resumed again and again
- **WHEN** a cell with 64 signals queued is suspended and resumed three times, in place or through its file
- **THEN** its memory counts the same after each

### Requirement: Senders of signals in another domain
In the pending signals of a cell that comes to another domain, live,
resumed or loaded, a sender that is the cell itself or a member of the
bundle it is loaded from SHALL have the number that cell has there; any
other SHALL read as 0.

#### Scenario: A sender's number in another domain
- **WHEN** a cell with a pending signal from its parent is loaded from a file alone, or moved to another domain, live or suspended
- **THEN** its handler sees `si_pid` 0; resumed in place, or loaded in a bundle with its parent, it sees the number the parent has now

#### Scenario: An old number that is a child's now
- **WHEN** cell 2 of a domain, with pending signals it sent itself, is loaded from a file alone or made a root, and its first child there gets the number 2
- **THEN** its handler sees its own new number, not 2

### Requirement: Signal state from a file is checked
Decoding a snapshot SHALL refuse handlers and alternate stacks outside
the lower half, actions on `SIGKILL` or `SIGSTOP`, masks blocking them,
more than 64 queued signals, signal numbers outside 1 to 64 and entries
of threads the snapshot does not have, and SHALL allocate nothing for a
count its bytes do not hold. An address an interrupted call writes to SHALL
be written only as the cell's own calls write, and an entry that names a
call its thread does not wait in SHALL affect no other cell.

#### Scenario: Forged handler
- **WHEN** a snapshot names a handler in the kernel half
- **THEN** decoding fails and no cell is created

#### Scenario: Addresses in a waiting call
- **WHEN** a file names a kernel address for the time left of a sleep, or for the `siginfo_t` of a `sigtimedwait`, and the call is interrupted after the load
- **THEN** nothing is written there, and the call ends with the cell's own error at most

#### Scenario: A call its thread does not wait in
- **WHEN** a file says that a running thread, or one waiting on a futex, waits in another call, and the loaded cell is signalled
- **THEN** only that cell can misbehave: the kernel and other cells carry on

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
