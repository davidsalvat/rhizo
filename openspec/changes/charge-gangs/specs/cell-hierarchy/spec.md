## MODIFIED Requirements

### Requirement: CPU weights between domains
Each cell SHALL have a CPU weight from 1 to 10,000 (default 100). Busy
domains SHALL share each CPU in proportion to their roots' weights
whatever their numbers of cells, and cells of a domain by their weights
flattened along the tree; an idle part's share SHALL go to the busy
ones. The time a cell runs SHALL count on every CPU that runs its
threads, up to and including the slice it ends in.

#### Scenario: Many cells do not buy CPU
- **WHEN** on one CPU a domain of 16 spinning cells and a domain of one spinning cell, with equal weights, run for 2 s
- **THEN** each domain gets half the CPU within 5 %

#### Scenario: A cell that ends within its slice
- **WHEN** a cell under an idle parent spins and exits before its slice ends
- **THEN** the time it ran is charged to its domain

### Requirement: CPU caps per subtree
A cell MAY have a CPU cap, a rate (such as 1.5 CPUs) bounding its whole
subtree over each period of 100 ms. A child's cap SHALL be at most its
parent's, caps SHALL only narrow, and a subtree that used its cap SHALL
not run until the next period, except for the slices its CPUs are in
when the cap is used up. The time of every CPU that runs a cell's threads
SHALL count.

#### Scenario: Capped subtree
- **WHEN** a subtree capped at 0.25 CPU spins next to an idle CPU
- **THEN** it gets at most 25 % of the CPU plus one time slice per period

#### Scenario: Threads on several CPUs
- **WHEN** a cell capped at 0.25 CPU spins with four threads next to idle CPUs
- **THEN** its threads together get at most 25 % of one CPU plus one time slice per period for each CPU that runs them
