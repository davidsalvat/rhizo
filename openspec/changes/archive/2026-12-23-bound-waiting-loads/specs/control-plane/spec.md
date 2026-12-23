# Spec Delta

## ADDED Requirements

### Requirement: Cells that wait for a parent
The kernel SHALL refuse a `load` of a suspended cell under a parent, before
any byte moves and with the figure passed, when the parent may have no
children, when the cells waiting for it would be, with the new one, more
than the children it may still have, or when their snapshots would together
be larger than the memory it has free. What waits in the whole subtree of
each ancestor with limits SHALL fit that ancestor's own limits too. A load
being received SHALL count as waiting.

#### Scenario: More cells than the parent may have
- **WHEN** a scoped client loads idle cells under a parent with room for 2 more, and resumes none
- **THEN** the third load is refused saying so, and after one of the two is killed another load succeeds

#### Scenario: More memory than the parent has
- **WHEN** a client loads under a parent a snapshot larger than the memory the parent has free
- **THEN** the load is refused with both sizes, and the host's end of the transfer gets no connection

#### Scenario: Load, start a child, load under the child
- **WHEN** snapshots that fill a cell's memory limit wait for it, a child is then started under it with room of its own, and a snapshot is loaded under that child
- **THEN** the load is refused with the ancestor's figure

### Requirement: Rows of ended cells
The control kernel SHALL keep the rows of at most 1,024 ended cells and
4 MiB of their output. Past either, the domain with the most of it SHALL
forget its cell that ended first, only after that cell's watchers got its
last output and its end, and the host its audit record. A promoted cell
SHALL count for the domain it came from.

#### Scenario: Run and kill for ever
- **WHEN** a client runs and kills an idle cell 1,100 times
- **THEN** the list holds 1,024 ended cells, and the audit log has 1,100 ends

#### Scenario: A quiet neighbour
- **WHEN** a cell of one domain prints and ends, and a client in another domain then runs and kills 1,100 cells, some of them promoted to roots first
- **THEN** the first cell is still listed with its exit status, and its output is still read

### Requirement: Waiting cells and changes of their parent
Cells already waiting for a parent SHALL stay when its room shrinks, their
resume refused if they no longer fit, and SHALL be ended when it ends, also
when its own parent's end ended it.

#### Scenario: A parent narrowed
- **WHEN** a cell waits for a parent whose limits are then lowered below what the cell asks for
- **THEN** the cell is still listed, its resume is refused, and it still waits

#### Scenario: A parent that ends
- **WHEN** a cell waits for a parent, and the parent of that parent is killed
- **THEN** `ps` shows the waiting cell killed, and the audit log has its end
