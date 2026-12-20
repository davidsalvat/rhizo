# Spec Delta

## ADDED Requirements

### Requirement: Pipes count
A cell's memory quota SHALL count each pipe it holds at its 64 KiB
capacity, from `pipe2` to the close of its last end, and a pipe past it
SHALL fail with `-ENOMEM`.

#### Scenario: Pipes until refused
- **WHEN** a cell with an 8 MiB memory quota makes pipes holding 64 KiB each until refused
- **THEN** `pipe2` fails with `-ENOMEM`, and the kernel's free memory drops by at most 9 MiB

### Requirement: Mapped file pages stay within the domain's kept pages
The page cache SHALL keep a domain's file page while a cell maps it, so
the pages a domain's cells map from the cache never exceed the pages kept
for that domain; a file page with no room SHALL be the cell's own copy,
counted in its quota.

#### Scenario: New file contents mapped without end
- **WHEN** a cell with an 8 MiB memory quota, in a domain that keeps 64 file pages, writes new contents into a 64 KiB file and maps them, 1024 times or until refused, keeping every mapping
- **THEN** the kernel's free memory drops by at most 8 MiB, 64 pages and 1 MiB, and every frame comes back when it ends
