## ADDED Requirements

### Requirement: The code of an approval
`rhizo approvals` SHALL print, with all each request grants, a code that is a
digest of what it prints. `rhizo approve ID` SHALL show the request and ask
when its input and output are a terminal, and SHALL need that code when they
are not.

#### Scenario: Number used again in another VM
- **WHEN** a script runs `rhizo approve 1` with the code of an add of a VM that ended, and another add waits as number 1
- **THEN** it is refused, the add goes on waiting, and `rhizo approvals` lists it

#### Scenario: No code outside a terminal
- **WHEN** a script runs `rhizo approve 1` without a code
- **THEN** it is refused, saying that `rhizo approvals` prints it
