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

#### Scenario: Placed or moved
- **WHEN** a fork is placed in another domain by the host, moved there with a cell below it, or promoted by its parent, and it and its source write over a file they had
- **THEN** no write copies a block

#### Scenario: No memory for its files
- **WHEN** the host places a fork without a memory limit in another domain, and its files do not fit twice in the kernel's memory
- **THEN** the request fails with the memory error, no block is copied, and the cell is where it was

#### Scenario: No memory half way
- **WHEN** a subtree is moved to another domain, and after its first cell has copies of its files there is no memory for those of the second
- **THEN** the request fails with the memory error, every cell has the parent, the limits and the domain it had, and all memory is back when they end
