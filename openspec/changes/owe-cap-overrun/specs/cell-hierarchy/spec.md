## MODIFIED Requirements

### Requirement: CPU caps per subtree
A cell MAY have a CPU cap, a rate (such as 1.5 CPUs) bounding its whole
subtree: per period of 100 ms its budget is that rate times the period. A
child's cap SHALL be at most its parent's, caps SHALL only narrow, and a
subtree that used its budget SHALL not run until a later period, except for
the slices its CPUs are in when the budget is used up. What those slices use
past the budget SHALL be owed: each period that begins pays one budget of it,
and the subtree SHALL stay stopped until it owes less than one. Time not used
SHALL give no credit. Over any time, a subtree SHALL thus use at most its rate
times that time, plus one budget and one slice for each CPU that runs it. The
time of every CPU that runs a cell's threads SHALL count.

What a subtree owes SHALL outlive a new value of its cap, a move, a suspend
and resume and a load in place of the capped cell, and pass in even parts to
the cells its end promotes. A snapshot's bytes SHALL NOT carry it. A stopped
cell SHALL still be killed, suspended or ended by a signal at once.

#### Scenario: Capped subtree
- **WHEN** a subtree capped at 0.25 CPU spins next to an idle CPU
- **THEN** it gets at most 25 % of the CPU plus one budget and one time slice over the whole time

#### Scenario: Threads on several CPUs
- **WHEN** a cell capped at 0.25 CPU spins with four threads next to idle CPUs
- **THEN** its threads together get at most 25 % of one CPU plus one budget and one time slice for each CPU that runs them, over the whole time

#### Scenario: A small cap on many CPUs
- **WHEN** a subtree of four spinning cells capped at 0.05 CPU runs for 20 periods on 4 vCPUs
- **THEN** it uses 100 ms of CPU time plus at most one budget and four slices

#### Scenario: Suspended to forget
- **WHEN** a capped cell that owes ten periods is suspended and resumed at once
- **THEN** it stays stopped until those ten periods passed
