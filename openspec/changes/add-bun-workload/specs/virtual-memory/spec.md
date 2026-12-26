# virtual-memory

## ADDED Requirements

### Requirement: Pages of a file are told apart
The kernel SHALL be able to tell a page of a cell's private file mapping, its
own program's pages among them, from a page of anonymous memory, whether the
cell has written to it or not. A page SHALL stay told apart through writes,
changes of permissions, splitting and joining of 2 MiB pages, forks, templates
and copies in memory, until it is unmapped or anonymous memory takes its
place. No 2 MiB page SHALL be made of pages of both kinds.

#### Scenario: Written after a fork
- **WHEN** a cell with a mapped file is forked and the copy writes to a page of it
- **THEN** the page is still told to be of a file, in both

#### Scenario: Anonymous memory over a file
- **WHEN** a cell maps anonymous memory over a page of a mapped file
- **THEN** that page is no longer told to be of a file, and its neighbours are

#### Scenario: Neighbours of both kinds
- **WHEN** one 4 KiB part of a split 2 MiB page of a file is replaced by anonymous memory and the cell writes to all the others
- **THEN** the parts are not joined into a 2 MiB page
