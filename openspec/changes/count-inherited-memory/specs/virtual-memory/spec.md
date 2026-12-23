## MODIFIED Requirements

### Requirement: Split 2 MiB pages
Each 4 KiB part of a 2 MiB page split by copy-on-write SHALL be returned to
the allocator when no mapping reaches it any more, neither one of that part
nor one of the whole page, whatever other parts are still mapped. Every
operation on 4 KiB pages (fork, unmapping, parking, snapshot capture and
restore, teardown) SHALL work on its parts.

#### Scenario: Parts unmapped one by one
- **WHEN** a cell unmaps the 4 KiB parts of a split page one by one while a snapshot still refers to one part
- **THEN** every other part is free again at once, and that part once the snapshot is dropped

#### Scenario: Fork of a split range
- **WHEN** a cell holding a split page is forked and the child writes a part the parent shares
- **THEN** each sees its own data and the page's frames are returned once all of them end

#### Scenario: The last whole mapping ends
- **WHEN** a copy that wrote one 4 KiB part of a shared 2 MiB page unmaps half of the other parts, and then the cell that maps the page whole ends
- **THEN** the parts the copy unmapped and the one it wrote are free, and the copy reads the rest unchanged
