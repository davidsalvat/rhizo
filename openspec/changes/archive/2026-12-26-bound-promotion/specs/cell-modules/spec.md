## MODIFIED Requirements

### Requirement: Approval of sensitive modules
An add SHALL wait for the approver when its entry asks for it or the
child would get egress its entry does not grant. The approver SHALL be
the parent, through an `approvals` channel the kernel gives it, or the
host; a cell SHALL have at most one pending request, refused after its
deadline, on a suspend, or once the cell is no longer a child of the
parent it waits for. Each answer SHALL be an audit record.

#### Scenario: Approve, deny, time out
- **WHEN** three adds needing approval are answered by approve, by deny, and not at all
- **THEN** the first makes the child, the second and third are refused, the third after its deadline

#### Scenario: The requester left its parent
- **WHEN** a parent promotes its child while an add of the child waits for the parent
- **THEN** the add fails with `ECANCELED` and makes no child
