## MODIFIED Requirements

### Requirement: Names and metadata
The kernel SHALL implement `fstat` and `newfstatat` on files and directories
(and `stat`, `lstat` on x86_64), `faccessat`, `getdents64`, `mkdirat` (and
`mkdir`), `unlinkat` (and `unlink`, `rmdir`), `renameat`, `renameat2`
without flags or with `RENAME_NOREPLACE` (and `rename`), `getcwd` and
`chdir`.

#### Scenario: Removing a non-empty directory
- **WHEN** a cell removes a directory that still has entries
- **THEN** it receives `-ENOTEMPTY`

## ADDED Requirements

### Requirement: Renaming without replacing
`renameat2` with `RENAME_NOREPLACE` SHALL give `-EEXIST` and change
nothing if the new name is taken, and otherwise rename as `renameat`. The
look and the move SHALL be one step for every cell that shares the files.
Any other flag SHALL give `-EINVAL`.

#### Scenario: Name taken
- **WHEN** a cell calls `renameat2` with `RENAME_NOREPLACE` and the new name exists
- **THEN** it receives `-EEXIST` and both files are as they were

#### Scenario: Two cells take one name
- **WHEN** two cells that share a live view each move another file of the view to the same free name with `RENAME_NOREPLACE`
- **THEN** one succeeds, the other receives `-EEXIST`, and the name holds the file of the first
