## ADDED Requirements

### Requirement: Blocks are written whole
One `write` or `pwrite` SHALL show other readers each 4 KiB block of the file
whole or not at all, and the file's size SHALL move past it once, wherever the
bytes are in the caller's memory. A write that ends short inside a block SHALL
count what it wrote of it. Between two blocks, or two parts of a reader's own
read, others may see different moments. `writev` and `pwritev` write each
buffer apart: a known limit.

#### Scenario: A file grows under its reader
- **WHEN** a cell appends blocks from memory that is not aligned to them, and another cell on another CPU reads the file of their volume from memory that is
- **THEN** every read gives a whole block or the end of the file

#### Scenario: A page brought in
- **WHEN** a block comes from two pages of the caller, and the second one is still in the snapshot the cell was resumed from
- **THEN** other readers see the block as it was, and then whole

#### Scenario: The memory ends inside a block
- **WHEN** a cell writes a block from memory whose second page it does not have
- **THEN** the write returns the bytes up to that page, and the rest of the block is as it was
