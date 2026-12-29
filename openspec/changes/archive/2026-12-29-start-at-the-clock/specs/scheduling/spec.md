# Scheduling delta

## ADDED Requirements

### Requirement: A cell starts at its domain's clock
While cells share the CPUs by weight, a new, copied or resumed cell SHALL start
at its domain's clock on the CPU it comes to: the virtual time of a cell that
always had work there. A cell that wakes or changes CPU SHALL be ahead of that
clock by what it used and has not waited for yet, or behind it by what it was
owed when it left, a slice at most. Time it did not use SHALL NOT be owed back,
and what a cell is owed SHALL NOT pass to another.

#### Scenario: A cell that slept
- **WHEN** a cell sleeps while the one other cell of its domain runs 500 slices, and then both have work
- **THEN** they take turns from then on

#### Scenario: A cell that blocks briefly
- **WHEN** a cell of a half to a fiftieth of its domain runs for less than a slice and then blocks for 1 ms or less, over and over, beside others that always have work
- **THEN** it gets 95 % of its part, or of what it can use if it waits for one slice of theirs each time when that is less

#### Scenario: What a cell is owed
- **WHEN** a cell that waited for its turn is followed by a new one, has a child, or goes to another domain and back
- **THEN** the cell that comes waits as any new one does

### Requirement: A cell keeps its part whatever its siblings do
While cells share the CPUs by weight, on one CPU a cell that always has work
SHALL get its part of its domain's time, by the shares of the cells that can run
at each moment, within a slice for each of them and two more, however long it
runs and whatever the others do.

#### Scenario: Cells that come and go
- **WHEN** cells that always have work run beside a sibling whose children end, are suspended and resumed, make children that end with them, move between parents, change weight or take turns, in any mix, on one CPU
- **THEN** the cells with work get their part within that bound, and none waits longer, at its share, than a slice for each cell that can run

#### Scenario: On several CPUs
- **WHEN** the same run on two to four CPUs
- **THEN** the cells with work, all of one weight, get at least half of their part, and none waits more than two slices longer for each CPU
