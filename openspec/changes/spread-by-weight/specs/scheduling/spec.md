# scheduling

## MODIFIED Requirements

### Requirement: Balanced queues
A preempted or yielding cell SHALL go back to the end of its CPU's queue unless
that queue holds more cells than the shortest one; then to the end of the
shortest. A new, resumed or forked cell SHALL join the shortest queue (the
lowest-numbered CPU on ties). A sleeper whose time has come SHALL join the
queue of the CPU that finds it. While cells share the CPUs by weight, "Queues
filled by weight" holds instead.

#### Scenario: Nobody starves
- **WHEN** in every round each CPU takes a cell and gives it back, in any order
- **THEN** every cell runs at least once in any run of as many rounds as there are cells, and the queues stay balanced

## ADDED Requirements

### Requirement: Queues filled by weight
While cells of more than one domain share the CPUs by weight, and until one
domain alone has had work for 100 ms of CPU time, a new, resumed or forked cell
SHALL join the queue of the CPU, of those it may use, with the least weight.
One that goes back or wakes SHALL go to another CPU only where that has much
less weight, or gave more CPU time for a weight. What it is owed SHALL go
along. A CPU SHALL not idle while a cell that may run there waits.

#### Scenario: Any weights
- **WHEN** two to six domains with one to five cells each, of any weights, that always have work, share two to eight CPUs, however the cells came to the queues
- **THEN** each cell gets at least three quarters of its due, and one due a whole CPU gets at least 95 % of it

#### Scenario: Many roots
- **WHEN** roots with one cell each, of any weights and however many, always have work
- **THEN** none waits longer than eight slices of its due, or five if all weigh the same; no bound is given yet for the wait among the cells of one domain with other weights

#### Scenario: One domain or two, over and over
- **WHEN** a second domain gets work and leaves it, over and over, beside one whose cells always have work
- **THEN** it gets no more than its part, and no cell of the other gets more than its due without it or than the length of the queues gives it, or waits longer than under the less favourable of the two ways to fill the queues

#### Scenario: One domain alone
- **WHEN** one domain alone has had work for 100 ms of CPU time
- **THEN** its cells go by the length of the queues, as cells of one weight do

#### Scenario: Cells made as roots
- **WHEN** cells of a domain end once they ran, and each is followed by another that is a root of its own until it is put into the domain
- **THEN** those of the domain that stay get their due

#### Scenario: A light cell beside a heavy one
- **WHEN** light cells that run for microseconds or milliseconds and sleep always wake on the CPU of a cell of a hundred times their weight, on four or eight CPUs
- **THEN** each runs within three slices of waking, and the heavy one keeps its CPU

#### Scenario: Cells that sleep and wake as often as they can
- **WHEN** such cells share four CPUs with cells that always have work
- **THEN** those that always have work seldom change CPU

#### Scenario: Within its set
- **WHEN** a cell with a CPU set wakes on a CPU outside it, or the least weight is outside it
- **THEN** it runs only on the CPUs of its set
