# files

## ADDED Requirements

### Requirement: Symbolic links
A cell's files SHALL hold symbolic links, followed as Linux follows them:
relative to the directory of the link, an absolute one from the cell's own
root, at most 40 for one path (`ELOOP`). Removing or renaming a link SHALL
act on the link. A link inside a view SHALL NOT lead out of the view: an
absolute one SHALL fail with `EXDEV`, and `..` in one stays at the view's
root, as in any path.

#### Scenario: A linked directory
- **WHEN** `/lib` is a link to `usr/lib` and a cell opens `/lib/a.so`
- **THEN** it reads `/usr/lib/a.so`, and `realpath` gives that name

#### Scenario: A loop
- **WHEN** a cell opens a path through a link to itself
- **THEN** it fails with `ELOOP`

#### Scenario: A link in a view
- **WHEN** a view holds a link to `/etc/passwd` and its receiver opens it
- **THEN** it fails with `EXDEV`, whether the receiver has that file or not
