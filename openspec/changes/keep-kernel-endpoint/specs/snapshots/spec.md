## ADDED Requirements

### Requirement: The kernel endpoint outlives a suspension
A cell resumed by the boot that took it SHALL keep its kernel endpoint with
its rights, and requests it sent before the suspension SHALL be answered;
one waiting for an approver is refused at the suspension (`ECANCELED`). A
cell loaded from bytes SHALL have none until the host gives it one, in
place of the closed one it recorded.

#### Scenario: An agent goes on adding after a suspension
- **WHEN** a cell with a kernel endpoint is suspended, resumed by the same boot, and asks for a module and for a child
- **THEN** both are made, on the endpoint it had open

#### Scenario: Suspended with a request on its way
- **WHEN** a cell is suspended after it sent a request and before it read the answer, and is resumed
- **THEN** it reads one answer to that request

#### Scenario: A copy asks on its own endpoint
- **WHEN** a cell that was suspended and resumed is copied, and the copy asks for a module on the kernel endpoint in its `/run/rhizo`
- **THEN** the module is the copy's child, and what it had open from its source reads as closed

#### Scenario: Loaded and given an endpoint
- **WHEN** the file of a cell that had a kernel endpoint is loaded and the host gives the cell one
- **THEN** the cell asks for a module on it

#### Scenario: What the host takes meanwhile stays taken
- **WHEN** the host revokes a suspended cell's kernel endpoint, or changes its module policy, and the cell is resumed
- **THEN** the cell has no kernel endpoint until the host gives another, and its next add is answered by the new policy
