# Spec Delta

## ADDED Requirements

### Requirement: Cells that wait for a parent
The kernel SHALL refuse a `load` of a suspended cell under a parent, before
any byte moves, when the parent may have no children, when the cells loaded
for that parent and not yet resumed would be, with the new one, more than
the children it may still have, or when their snapshots would together be
larger than the memory it has free. A load being received SHALL count. The
refusal SHALL give the figure that was passed. Cells already waiting SHALL
stay when the parent's room shrinks, and SHALL be ended when the parent
ends.

#### Scenario: More cells than the parent may have
- **WHEN** a scoped client loads idle cells under a parent with room for 2 more, and resumes none
- **THEN** the third load is refused saying so, and after one of the two is killed another load succeeds

#### Scenario: More memory than the parent has
- **WHEN** a client loads under a parent a snapshot larger than the memory the parent has free
- **THEN** the load is refused with both sizes, and the host's end of the transfer gets no connection

#### Scenario: A parent that ends
- **WHEN** a cell waits for a parent and the parent is killed
- **THEN** `ps` shows the waiting cell killed, and the audit log has its end
