# Cell hierarchy

## ADDED Requirements

### Requirement: A cell that joins another domain has files of its own
A cell that joins another domain SHALL take copies of its files, as of its
pages, public files and what a template holds excepted. A memory limit SHALL
NOT refuse them, and names it had not counted SHALL count from then on, past
its limit if need be. At an end by parts the
kernel SHALL stop between two blocks once a part's time is over, whether it
copies them or passes them over, and cells
that stay behind SHALL run between parts. Bytes they write SHALL NOT reach the
cell that leaves.

#### Scenario: A cell and its fork
- **WHEN** a cell with a file and its fork are promoted at their parent's end, at once or in parts, and both write over the file
- **THEN** no write copies a block

#### Scenario: A template that is there
- **WHEN** a template made from a fork of the two is there when they are promoted, and ends before they write
- **THEN** every write of both copies

#### Scenario: At its limit
- **WHEN** a cell whose limit is what it counts, and its fork, are promoted
- **THEN** both are kept, and the fork counts, past its limit, its tables and the names in its directories, which it had not counted

#### Scenario: Between two parts
- **WHEN** a cell's file is half copied and its fork writes over the file
- **THEN** the cell has the bytes of before, or, if it is killed there, all it took is back
