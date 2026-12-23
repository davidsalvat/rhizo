## ADDED Requirements

### Requirement: The operator approves for delegated policies
An add that a delegated module policy has wait SHALL be answered by the
operator, whatever approver the delegation names: no cell SHALL approve an
add under a policy a cell gave. A delegation naming the parent as approver
SHALL be refused where the delegator's policy names the host.

#### Scenario: The delegator approves nothing
- **WHEN** a cell whose policy marks `python` with `ask` adds a module delegating it that entry with itself as approver, and the module adds `python`
- **THEN** the add waits for the operator, the delegator's own answer to it is refused, and the operator's approval makes the module
