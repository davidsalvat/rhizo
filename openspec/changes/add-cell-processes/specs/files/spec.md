# Spec Delta

## MODIFIED Requirements

### Requirement: Files are private
A cell SHALL NOT see or change another cell's files, except through a view
granted to it or as a process of the same crew. Renaming, creating or
removing a file SHALL change only the caller's own tree, which is its
crew's, and the views it shares.

#### Scenario: Two cells, same path
- **WHEN** two cells write different contents to the same path
- **THEN** each reads its own contents

#### Scenario: Renames do not signal
- **WHEN** a cell renames, creates and removes files in a loop while another cell with no view of its files lists and stats the same paths in its own tree
- **THEN** the second cell's listings never change

## ADDED Requirements

### Requirement: The crew's file tree
Every process of a crew SHALL see the changes of the others to its files,
mounted views included, as soon as the call that makes them returns. A
process that ends in the middle of a call SHALL leave each directory change
whole or not made, and the pieces of a write it had finished.

#### Scenario: Compile and run
- **WHEN** a process writes a C file, runs `gcc` on it and then runs the program `gcc` wrote
- **THEN** the program runs and prints what it prints on Linux

#### Scenario: Killed in the middle
- **WHEN** processes are killed while they write, rename and truncate files that others of their crew use
- **THEN** the others go on, every name leads to a file or to none, and every frame comes back at the crew's end
