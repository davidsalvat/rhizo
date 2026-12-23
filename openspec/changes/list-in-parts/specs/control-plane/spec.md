# Spec Delta

## ADDED Requirements

### Requirement: Lists in parts
`list`, `grants` and `approvals` SHALL be answerable in parts: the rows
numbered from a given one on, in rising order, at most 64 KiB of them, with
how far the listing goes. Whatever the number of cells and what they hold,
the host SHALL be able to list all of them. Over one listing a cell SHALL
appear at most once, and one that is there from the first part to the last
SHALL appear. A listing SHALL end even if cells keep starting.

#### Scenario: More cells than one frame holds
- **WHEN** a kernel holds cells whose rows together pass 1 MiB, and the operator runs `rhizo ps`
- **THEN** it shows each of them once

#### Scenario: Cells come and go between parts
- **WHEN** a cell ends and another starts between two parts of a list
- **THEN** every cell that lived through the listing is shown once, and neither of the two is shown twice

#### Scenario: A scoped list
- **WHEN** a client scoped to a cell lists in parts
- **THEN** it gets the cells of that subtree only, in every part

#### Scenario: A kernel of the version before
- **WHEN** the host lists the cells of a kernel that does not know parts
- **THEN** it asks for the whole list, as before

### Requirement: Lists when memory is short
When memory is short, the parts of a list SHALL be smaller. A part SHALL be
refused only when memory cannot hold one row, and the kernel keeps running.
Module children that memory has no room to enter in the kernel's table SHALL
be counted in the list, and `rhizo ps` SHALL print that count.

#### Scenario: Little memory left
- **WHEN** cells have taken nearly all memory and the operator runs `rhizo ps`
- **THEN** it shows every cell, in more parts, and the kernel keeps running

#### Scenario: Module children without room
- **WHEN** agents have started three module children since the last request, memory has no room to enter them, and the operator runs `rhizo ps`
- **THEN** it lists the other cells, and says on standard error that 3 module children are not listed because the kernel is short of memory

### Requirement: The tree shows every cell
`rhizo ps --tree` SHALL print every cell the listing gave exactly once,
also when a cell moved, or its parent ended, while the list was read.

#### Scenario: Two cells swap places
- **WHEN** the list was read while a parent and its child changed places, so that each names the other as its parent
- **THEN** both are printed, once each
