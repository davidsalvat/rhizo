## ADDED Requirements

### Requirement: An approval is of the module shown
An approval SHALL hold only for the module as loaded when the approver was
shown it: an add that would by then get another version, or the same
version loaded again, SHALL be refused with `ESTALE`, and make no child.

#### Scenario: The module changed meanwhile
- **WHEN** an add waits for approval of a module, a newer version of it that the policy allows is loaded, and the approver approves
- **THEN** the add fails with `ESTALE` and makes no child, and the cell's next add waits for approval of the newer version

#### Scenario: The same version loaded again
- **WHEN** an add waits for approval of a module, that version is unloaded and loaded again, and the approver approves
- **THEN** the add fails with `ESTALE` and makes no child
