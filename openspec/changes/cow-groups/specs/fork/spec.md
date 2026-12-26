## MODIFIED Requirements

### Requirement: Copy-on-write of a 2 MiB page copies 4 KiB
The first write to a 2 MiB page that another cell, a template or a
snapshot still holds SHALL copy only the 4 KiB page written: the
writer's 2 MiB mapping SHALL become 4 KiB mappings that keep sharing the
parts not written, copy-on-write. A 2 MiB page the writer alone holds
SHALL be written in place, as SHALL a 4 KiB part of a split page that
no one else holds.

#### Scenario: One byte written by a copy
- **WHEN** a copy of a template that holds a written 2 MiB page writes one byte of it
- **THEN** the copy takes one 4 KiB frame for the page written and one for the table that splits the 2 MiB page, the template's page is unchanged, and the copy reads the template's data everywhere else in the 2 MiB

#### Scenario: Last holder
- **WHEN** every other holder of a split page ends and the remaining cell writes another part of it
- **THEN** the write goes in place, without a copy, and every frame is free again once that cell ends

### Requirement: Split page promoted back by a copy
A copy that has made a fixed number of the groups of one split 2 MiB
page its own SHALL copy the rest of that page on its next write to it
and map it as one private 2 MiB page again, when all its parts have the
same permissions and a 2 MiB block is free.

#### Scenario: Copy writing a whole 2 MiB page
- **WHEN** a copy of a template writes every 4 KiB part of a 2 MiB page the template holds
- **THEN** the copy ends up with one private 2 MiB page, the 4 KiB copies and the table it made before are returned, and the template's page is unchanged

#### Scenario: A few groups stay split
- **WHEN** a copy writes parts in fewer groups of a split page than the number at which it is promoted
- **THEN** the page stays split and the copy holds only those groups' frames and the table

## ADDED Requirements

### Requirement: Later writes to a split page copy their group
Each write to a part of a split 2 MiB page after its first SHALL also
make the cell's own the other parts of its aligned group, of the size
the design chooses: copied where still shared, made writable in place
where no one else holds them. Parts that are read-only,
write-or-execute or unchanged since a tracked save SHALL be left as
they are. A write SHALL succeed even when memory has no frame for the
rest of its group.

#### Scenario: Second write copies its group
- **WHEN** that copy then writes another part of the same group
- **THEN** it takes one frame for each other part of the group, every part of the group reads what the template holds or what the copy wrote, and the template's page is unchanged

#### Scenario: Group refused by memory
- **WHEN** a copy writes a second part of a split page while memory has room for fewer frames than its group
- **THEN** the write succeeds, the parts with no frame stay shared, and later writes to them succeed as frames come free

#### Scenario: Diff of a tracked copy
- **WHEN** a tracked cell writes one part of a 2 MiB page it alone holds after its tracked save, is forked, and the copy writes two other parts of one group of that page and is saved as a diff
- **THEN** the diff holds the three pages written and no other page of the group
