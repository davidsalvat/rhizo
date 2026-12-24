## MODIFIED Requirements

### Requirement: Subtree kill and suspend in parts
`kill`, `kill --tree` and `suspend --tree` SHALL be done in parts while the
control kernel keeps answering requests and other cells keep running; no part
SHALL go on after 5 ms, also inside one cell's memory, but for the capture of
one cell's snapshot, which SHALL NOT be split. The reply SHALL come when the
last part ends, the memory of the cells it killed then being free.

#### Scenario: A kill beside many small ends
- **WHEN** the host kills a subtree of 4,000 cells while, in another domain, cells keep exiting above one child each
- **THEN** the kill ends in as many parts as it takes alone, give or take one

#### Scenario: Requests during a long kill
- **WHEN** the host kills a subtree of 65,000 cells and sends `ps` meanwhile
- **THEN** `ps` is answered before the kill ends, listing the cells not yet reached under a closing top

#### Scenario: A kill of one large cell
- **WHEN** the host kills a cell holding 1 GiB in 4 KiB pages and sends `ps` meanwhile
- **THEN** `ps` is answered before the kill, and the memory is free when the kill is answered
