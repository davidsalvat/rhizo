## ADDED Requirements

### Requirement: Parked cells
The kernel SHALL be able to park a cell that has no runnable thread:
free its page tables and keep the frames it maps, with their
permissions, without copying them. A parked cell SHALL keep its
identifier, place in the tree, files, sockets, handles, quotas and the
waits of its threads.

#### Scenario: Memory of a parked fork
- **WHEN** 1000 forks of a template of `idle`, each run into its sleep, are parked
- **THEN** they hold at most 7,168 bytes each

#### Scenario: A running cell is not parked
- **WHEN** the host asks to park a cell that has a runnable thread, or a frozen template
- **THEN** nothing is parked and the call says so

### Requirement: Parked cells wake as live ones
A parked cell SHALL be woken by what would wake it live (its deadline, a
change on a socket it waits on, a host wake-up). It SHALL then run on
from where it was, with the same memory contents, its output and exit
status identical to a run where it was never parked.

#### Scenario: Deadline
- **WHEN** a cell sleeping for 50 ms is parked
- **THEN** it runs again once its deadline passes, and its output is that of an unparked run

#### Scenario: Socket
- **WHEN** a cell waiting in `epoll_wait` on a socket is parked and another cell writes to that socket
- **THEN** the parked cell wakes and reads the data

#### Scenario: Woken short of memory
- **WHEN** a parked cell is woken by the host, or sent a signal its handler takes, while memory cannot hold its tables, and memory is given back before it runs
- **THEN** it runs on as a cell woken or signalled live would: the wake-up or the signal is not lost

#### Scenario: A signal that wakes nothing, short of memory
- **WHEN** a parked cell whose tables do not fit is sent a signal it blocks and one it ignores
- **THEN** it stays parked and asleep, the blocked one pending, and wakes at its deadline as it would have

#### Scenario: SIGKILL short of memory
- **WHEN** a parked cell whose tables do not fit is sent `SIGKILL`
- **THEN** it ends by it at once

#### Scenario: Suspend of a parked cell
- **WHEN** a parked cell is suspended and resumed
- **THEN** it runs on as a cell suspended live would

### Requirement: Parking under memory pressure
When a cell is filed into the scheduler and free memory is below the
kernel's parking watermark (4 MiB above what cells may not take), the
kernel SHALL park waiting cells without a memory limit, those without a
deadline and those with the furthest deadline first, until free memory
is above the watermark or every such cell is parked. Above the
watermark, it SHALL park no cell by itself.

#### Scenario: Pressure
- **WHEN** idle cells are forked until memory runs out
- **THEN** at least three times as many are held as without parking, and each one still wakes on its deadline

### Requirement: What parking under pressure leaves out
A cell with a memory limit SHALL be parked only on request, never under
pressure: what its limit leaves is set aside for it. Parking runs only
when a cell is filed, so a single allocation larger than the
watermark's margin MAY be refused before any cell is parked.

#### Scenario: A cell with a memory limit is not parked under pressure
- **WHEN** a waiting cell with a memory limit is filed while free memory is below the watermark
- **THEN** it is not parked, and it is woken and runs as it would with memory free
