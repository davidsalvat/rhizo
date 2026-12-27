# Scheduling delta

## ADDED Requirements

### Requirement: Waits by weight do not grow with time
While cells share the CPUs by weight, a cell alone in its domain that can run
SHALL wait for a CPU no longer than its weight gives: at most `2 W / w + 3`
times the longest slice charged so far, `W` being the sum of the domains'
weights and `w` its own, however long the machine has run and however uneven
the work of its CPUs was. A domain SHALL NOT gain CPU time by sleeping, by
changing CPU or by having more cells: it brings to a CPU what it used and has
not waited for yet, and no credit.

#### Scenario: CPUs side by side
- **WHEN** one to four CPUs run up to nine domains of any weights from 50 to 400, whose cells run slices of any length up to two nominal slices, sleep and change CPU
- **THEN** every cell alone in its domain waits within that bound, and each domain is charged no more than its weight gives at the pace of the CPU with the least work, within one longest slice a CPU and two more

#### Scenario: Beside two busy domains a CPU
- **WHEN** a cell sleeps 1 ms a hundred times beside two spinning cells for each CPU, each cell its own domain, round robin and then by weight
- **THEN** by weight the median time from the end of a sleep until it runs is at most four times that of round robin, and over the second fifty sleeps at most twice that of the first and a round robin delay more

#### Scenario: A clock that goes round
- **WHEN** a domain slept while its CPU's clock went half round its range, so that it seems ahead of it
- **THEN** its cell runs within as many slices as one that owes all a domain can
