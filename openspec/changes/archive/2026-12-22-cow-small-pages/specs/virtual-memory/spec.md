## ADDED Requirements

### Requirement: Split 2 MiB pages
A 2 MiB page split by copy-on-write SHALL be counted as one page whose
references are the mappings of any of its 4 KiB parts, large or small;
it SHALL be returned to the allocator whole when its last reference goes,
and every operation on 4 KiB pages (fork, unmapping, parking, snapshot
capture and restore, teardown) SHALL work on its parts.

#### Scenario: Parts unmapped one by one
- **WHEN** a cell unmaps the 4 KiB parts of a split page one by one while a snapshot still refers to one part
- **THEN** the page stays allocated until the snapshot is dropped, and then every frame is free again

#### Scenario: Fork of a split range
- **WHEN** a cell holding a split page is forked and the child writes a part the parent shares
- **THEN** each sees its own data and the page's frames are returned once all of them end
