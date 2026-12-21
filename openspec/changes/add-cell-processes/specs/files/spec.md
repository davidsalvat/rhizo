# Spec Delta

## MODIFIED Requirements

### Requirement: Files are private
A cell SHALL NOT see or change another cell's files, except through a view
granted to it or the file tree of its family. Renaming, creating or
removing a file SHALL change only the caller's own tree, its family's,
and the views it shares.

#### Scenario: Two cells, same path
- **WHEN** two cells write different contents to the same path
- **THEN** each reads its own contents

#### Scenario: Renames do not signal
- **WHEN** a cell renames, creates and removes files in a loop while another cell with no view of its files lists and stats the same paths in its own tree
- **THEN** the second cell's listings never change

## ADDED Requirements

### Requirement: The family's file tree
At a cell's first process child, its tree but `/run/rhizo` SHALL become
a volume shared read-write by every process of its family. Files in it
SHALL be mappable privately and startable, and Unix socket names SHALL
be made in it. A cell that never makes a process SHALL keep its own
tree.

#### Scenario: Compile and run
- **WHEN** a process writes a C file, runs `gcc` on it and then runs the program `gcc` wrote
- **THEN** the program runs and prints what it prints on Linux
