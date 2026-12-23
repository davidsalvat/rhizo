# Spec Delta

## ADDED Requirements

### Requirement: An owner without its grant shares nothing
When the grant of a live view's owner, or of a copy of its owner, is revoked
while the cell lives, the cell SHALL keep the directory as it was then, as
files of its own: it SHALL see no later change of another cell there, and no
other cell its changes. What it had open there SHALL go on. The same SHALL
hold for templates, and for copies made afterwards. A cell suspended at that
time SHALL have the files as they were when it was suspended.

#### Scenario: Forks of an owner
- **WHEN** a cell that owns a live view is forked, its grant is revoked, it is forked again, and then all three write in the directory
- **THEN** each has the files as they were at the revocation and its own changes only, and the receivers' directories are empty

#### Scenario: One fork's grant
- **WHEN** the derived grant of one fork of the owner is revoked
- **THEN** that fork has its own files from then on, and the owner, its other forks and the receivers go on sharing the view
