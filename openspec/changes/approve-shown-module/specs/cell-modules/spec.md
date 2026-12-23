## ADDED Requirements

### Requirement: An approval is of the module shown
An approval SHALL hold only for the module file the approver was shown: an
add that would by then get another version, or the same version from
another file, SHALL be refused with `ESTALE`, and make no child.

#### Scenario: The module changed meanwhile
- **WHEN** an add waits for approval of a module, a newer version of it that the policy allows is loaded, and the approver approves
- **THEN** the add fails with `ESTALE` and makes no child, and the cell's next add waits for approval of the newer version
