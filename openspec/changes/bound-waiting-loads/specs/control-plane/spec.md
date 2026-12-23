# Spec Delta

## ADDED Requirements

### Requirement: Cells that wait for a parent
The kernel SHALL refuse a `load` of a suspended cell under a parent, before
any byte moves and with the figure passed, when the parent may have no
children, when the cells waiting for it would be, with the new one, more
than the children it may still have, or when their snapshots would together
be larger than the memory it has free. A load being received SHALL count as
waiting.

#### Scenario: More cells than the parent may have
- **WHEN** a scoped client loads idle cells under a parent with room for 2 more, and resumes none
- **THEN** the third load is refused saying so, and after one of the two is killed another load succeeds

#### Scenario: More memory than the parent has
- **WHEN** a client loads under a parent a snapshot larger than the memory the parent has free
- **THEN** the load is refused with both sizes, and the host's end of the transfer gets no connection

### Requirement: Waiting cells and changes of their parent
Cells already waiting for a parent SHALL stay when its room shrinks, their
resume refused if they no longer fit, and SHALL be ended when it ends.

#### Scenario: A parent narrowed
- **WHEN** a cell waits for a parent whose limits are then lowered below what the cell asks for
- **THEN** the cell is still listed, its resume is refused, and it still waits

#### Scenario: A parent that ends
- **WHEN** a cell waits for a parent and the parent is killed
- **THEN** `ps` shows the waiting cell killed, and the audit log has its end
