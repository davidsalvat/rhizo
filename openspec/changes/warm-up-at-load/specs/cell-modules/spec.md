## ADDED Requirements

### Requirement: Warm-up at load
A module built by `rhizo module build` SHALL hold no memory that package code
has written: it is saved before its warm-up, and its manifest SHALL say that
its warm-up runs at load. Loading it SHALL run the warm-up in a cell with no
network, handle or channel, within a deadline, and SHALL freeze and enter it
only if every file is as it was in the module.

#### Scenario: Import that leaves memory its files do not explain
- **WHEN** a package patches one of its functions at random when imported during the build
- **THEN** the module file holds nothing of it, and each load runs the import again

#### Scenario: Warm-up that fails at load
- **WHEN** the warm-up of a loaded module ends, exceeds its deadline or changes a file
- **THEN** the load fails naming the reason, the module is not in the table and no cell of it is left

#### Scenario: Module built before
- **WHEN** a module whose manifest does not say when its warm-up runs is loaded
- **THEN** it loads as before, and `module review` says its memory is not reproduced
