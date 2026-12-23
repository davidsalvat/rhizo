## MODIFIED Requirements

### Requirement: Copy-on-write of a 2 MiB page copies 4 KiB
Except in a fork with a memory limit, a write to a 2 MiB page that another cell, a template or a snapshot
still holds SHALL copy only the 4 KiB page written: the writer's 2 MiB
mapping SHALL become 4 KiB mappings that keep sharing the parts not
written, copy-on-write. A 2 MiB page the writer alone holds SHALL be
written in place, as SHALL a 4 KiB part of a split page that no one else
holds.

#### Scenario: One byte written by a copy
- **WHEN** a copy of a template that holds a written 2 MiB page writes one byte of it
- **THEN** the copy takes one 4 KiB frame for the page written and one for the table that splits the 2 MiB page, the template's page is unchanged, and the copy reads the template's data everywhere else in the 2 MiB

#### Scenario: Last holder
- **WHEN** every other holder of a split page ends and the remaining cell writes another part of it
- **THEN** the write goes in place, without a copy, and every frame is free again once that cell ends

## ADDED Requirements

### Requirement: A fork with a memory limit copies 2 MiB pages whole
A write by a cell with a memory limit to a 2 MiB page that counts in its
memory and in another cell's SHALL copy the page whole.

#### Scenario: One byte written by a fork with a limit
- **WHEN** a cell with a memory limit holding a written 2 MiB page is forked, and the fork writes one byte of it
- **THEN** the fork maps a 2 MiB page of its own, its count does not change, and the cell's page is unchanged
