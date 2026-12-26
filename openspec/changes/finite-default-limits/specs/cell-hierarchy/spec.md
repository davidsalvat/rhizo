# Delta: cell-hierarchy

## ADDED Requirements

### Requirement: Cells without a memory limit leave memory free
Where the host turns the rule on at boot, the kernel SHALL refuse memory to
a cell without a memory limit when it would then hold more than three times
the memory left free for cells, not counting what is set aside for cells
with a limit. The refusal SHALL be the one the cell gets when the machine is
full. The rule SHALL set nothing aside. Without the option there SHALL be no
such rule.

#### Scenario: One cell takes all it can
- **WHEN** a cell without a memory limit takes memory until refused
- **THEN** it holds at most 75 % of what was free for cells, and a new cell runs to its end beside it

#### Scenario: Several do
- **WHEN** two cells without a memory limit, one after the other, take memory until refused
- **THEN** a sixteenth of what was free for cells is left, and a new cell runs to its end

### Requirement: Only a memory limit sets memory aside

The rule for cells without a memory limit SHALL promise no room: several of
them MAY leave too little for a new program. Only a memory limit SHALL set
memory aside.

#### Scenario: A limit beside a runaway

- **WHEN** a cell has a memory limit and one without a limit takes all it can
- **THEN** the cell with the limit still gets all of its own

### Requirement: Copies under the rule for cells without a limit
The kernel SHALL count the memory a cell without a memory limit takes to copy
pages, file data and file tables it shares, and SHALL refuse a copy that would
take that count past three times what is then left free, or past twice for file
data and tables. What the cell holds besides SHALL NOT count there. Only the
host SHALL be able to set the count back to zero.

#### Scenario: Copies write what they share
- **WHEN** a cell without a memory limit and its copy, or two cells of a template, write pages they share, one after another
- **THEN** one is refused a page once it copied three times what is left free, and a new cell still runs

#### Scenario: A big cell is forked
- **WHEN** a cell at the most the rule lets it hold is forked three times, and each of the four writes a little of what it shares
- **THEN** all four go on

#### Scenario: Asking for copies clears nothing
- **WHEN** a cell without a memory limit asks for a copy of itself, which is refused, between its writes to pages it shares
- **THEN** it is refused a page as if it had not asked

### Requirement: Giving back under the rule for cells without a limit
A page or file data that a cell without a memory limit gives back SHALL count
as given back only when no other cell and no view of a cell's files holds it.

#### Scenario: Giving back what others hold
- **WHEN** a copy of a cell without a memory limit takes memory until refused, unmaps as much of what it shares, and starts again
- **THEN** a sixteenth of what was free for cells is left

#### Scenario: Trading or rewriting a shared file
- **WHEN** a copy of a cell without a memory limit shares a file of half the memory and truncates it to write another, or writes it again, until refused
- **THEN** the write fails with `ENOSPC`, the cell goes on, and a sixteenth of what was free for cells is left

#### Scenario: A file mapped and emptied
- **WHEN** a cell without a memory limit writes a file of its own, maps it, empties it and unmaps it, many times
- **THEN** it holds no more for it than before

### Requirement: Coming back under the rule for cells without a limit
The rule SHALL NOT keep the kernel from ending, suspending, resuming or
copying a cell. A cell that comes back holding more than the rule allows
SHALL keep all it had and get no more.

#### Scenario: Suspended at the most it may hold
- **WHEN** a cell at the most the rule lets it hold is suspended, resumed and forked
- **THEN** each succeeds and every page reads as before

#### Scenario: Back with more than the rule allows
- **WHEN** a file whose cell holds more than the rule allows in this VM is loaded and resumed
- **THEN** the cell reads all its pages and is refused more
