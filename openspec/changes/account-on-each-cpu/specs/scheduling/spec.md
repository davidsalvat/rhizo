# scheduling

## ADDED Requirements

### Requirement: A domain has an account on each CPU
While cells share the CPUs by weight, a domain's weight SHALL be parted among
the CPUs by the shares of its cells that are queued or run on each. The parts
SHALL add up to no more than the weight, and none SHALL be nothing on a CPU
where a cell of the domain has work. A CPU SHALL choose by these parts and by
what was used on it. A CPU cap SHALL stay one for all CPUs.

#### Scenario: Every cell runs
- **WHEN** two to six domains of one weight, with two to five cells each that always have work, share two to eight CPUs, however the cells came to the queues
- **THEN** each cell gets at least three quarters of its due, and waits no longer than five slices of its due

#### Scenario: A cap over several CPUs
- **WHEN** the cells under a capped node run on four CPUs at once
- **THEN** together they get the cap in each period, but for what each CPU's last slice ran over

### Requirement: A part that goes and comes back gives no time
When the last of a domain's cells on a CPU stops having work there and one
comes back later, the domain SHALL be owed nothing for the time between, and
SHALL still wait for what it used ahead of the others.

#### Scenario: A cell that sleeps and wakes on one CPU
- **WHEN** a domain that always has work on one CPU has a cell on another that sleeps and wakes, over and over, beside another domain's
- **THEN** that cell gets no more than its domain's part of that CPU, within two slices for each time it wakes
