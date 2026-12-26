## ADDED Requirements

### Requirement: Live view numbers are never used twice
The kernel SHALL NOT give a live view a number that another one had since
the kernel started. When none is left it SHALL refuse to share a directory
or grant a volume that has none, as when memory runs out, leaving the
directory its owner's and the other views as they were.

#### Scenario: No number left
- **WHEN** the last number was given to a view, and the host shares another cell's directory
- **THEN** it is refused, the directory reads as before, and a cell granted the first view reads that view's files

#### Scenario: No number left for a volume
- **WHEN** no number is left, and the host grants a volume that no cell holds
- **THEN** it is refused and the volume detached, and its files are as they were when it is granted later
