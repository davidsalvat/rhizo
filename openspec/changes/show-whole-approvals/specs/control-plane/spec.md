## MODIFIED Requirements

### Requirement: Approvals from the host
The kernel SHALL send the host an event for each module request whose
approver is the host (an `approval-asked` audit record, protocol 5), and
`rhizo approvals`, `rhizo approve ID` and `rhizo deny ID` SHALL list and
answer them. `approve` SHALL show the request and ask when its input and
output are a terminal, and SHALL need the code `approvals` printed for it, a
digest of all it shows, when they are not. Every answer, and every waiting request refused at its
deadline or cancelled, SHALL be an audit record saying who answered.

#### Scenario: Operator approves
- **WHEN** an agent asks for an `ask` module and the operator runs `rhizo approve` on its request
- **THEN** the agent receives the module's channel

#### Scenario: Nothing waiting
- **WHEN** the operator runs `rhizo approve 7` or `rhizo deny 7` and no request waits as number 7
- **THEN** it is refused, saying so, and `rhizo approvals` lists nothing

#### Scenario: Number used again in another VM
- **WHEN** a script runs `rhizo approve 1` with the code of an add of a VM that ended, and another add waits as number 1
- **THEN** it is refused, the add goes on waiting, and `rhizo approvals` lists it
