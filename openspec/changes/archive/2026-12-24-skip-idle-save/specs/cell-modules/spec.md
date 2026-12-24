## ADDED Requirements

### Requirement: Time for a review's install
`rhizo module review --files` SHALL install a module's wheels within 60 s, or
within the time `--deadline` gives. One that runs out of time SHALL fail
naming that option and leave no cell.

#### Scenario: Install that takes too long
- **WHEN** an operator reviews a module of wheels with `--files` and a deadline shorter than its install
- **THEN** the review fails naming `--deadline`, and no cell of it is left

### Requirement: Packages nobody asked to import do not run
From its start until it is frozen, the cell of a load SHALL run no code of a
package unless the manifest's `warm_up` names packages to import.

#### Scenario: Built without an import
- **WHEN** a package whose import changes its files is built without `--import`
- **THEN** the build writes the module with the files the wheels hold
