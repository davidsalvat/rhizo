# files

## ADDED Requirements

### Requirement: Symbolic links
A cell's files SHALL hold symbolic links, followed as Linux follows them:
relative to the directory of the link, an absolute one from the cell's own
root, at most 40 for one path (`ELOOP`) and at most 16 KiB of their targets
(`ENAMETOOLONG`). A target SHALL count against the cell's memory while its
link exists. A volume on disk SHALL hold no links. Removing or renaming a link
SHALL act on the link.

#### Scenario: A linked directory
- **WHEN** `/lib` is a link to `usr/lib` and a cell opens `/lib/a.so`
- **THEN** it reads `/usr/lib/a.so`, and `realpath` gives that name

#### Scenario: A loop
- **WHEN** a cell opens a path through a link to itself
- **THEN** it fails with `ELOOP`

### Requirement: Links in shared directories
A link inside a view SHALL NOT lead out of the view: an
absolute one SHALL fail with `EXDEV`, and `..` in one stays at the view's
root, as in any path. For the cell that shares the directory, its links SHALL
lead where they did, until another cell can write there: from then on, also
once that cell no longer can, one that leads out SHALL fail with `EXDEV`.

#### Scenario: A link in a view
- **WHEN** a view holds a link to `/etc/passwd` and its receiver opens it
- **THEN** it fails with `EXDEV`, whether the receiver has that file or not

#### Scenario: Links of a directory shared to read
- **WHEN** a cell with a link `/usr/lib/ssl/openssl.cnf` to `/etc/ssl/openssl.cnf` shares `/usr` with another that only reads it, and later with one that writes there
- **THEN** it opens the file through the link as before while no other cell can write there, and fails with `EXDEV` from then on

#### Scenario: Programs of a shared directory
- **WHEN** a cell starts a program of its `/usr/bin`, by its name or through a link there, after it gave another cell a snapshot view of `/usr`, and again after it shared `/usr` as a live view
- **THEN** the program starts in the first case, in a copy of the cell too, and is refused in the second

#### Scenario: A link replaced while it is followed
- **WHEN** one cell replaces a name in a shared view with a link out of it, over and over, while another opens paths through that name
- **THEN** every open gives a file of the view or fails, never a file outside it

#### Scenario: Into the kernel's directory
- **WHEN** a cell's own link points to `/run/rhizo/kernel`, and a view it was given holds the same link
- **THEN** the first opens as the path itself does, and the second fails with `EXDEV`
