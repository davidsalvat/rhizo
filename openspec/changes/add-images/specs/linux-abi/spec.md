# linux-abi

## ADDED Requirements

### Requirement: Making and reading symbolic links
`symlink` and `symlinkat` SHALL make a link, whose name and target count
against the cell's memory (`ENOSPC` past its limit; `EPERM` on a volume on
disk). `readlink` and `readlinkat` SHALL give a link's target, cut at the
buffer's size, and `EINVAL` for what is no link. `getdents64` SHALL give its
type as `DT_LNK`.

#### Scenario: Links until refused
- **WHEN** a cell with a memory limit makes links with long targets until a call fails
- **THEN** it fails with `ENOSPC`, and removing one link makes room for one more

### Requirement: Calls on symbolic links
`lstat`, and `newfstatat`, `statx`, `faccessat2` and `utimensat` with
`AT_SYMLINK_NOFOLLOW`, SHALL act on the link itself. `openat` with
`O_NOFOLLOW` SHALL fail with `ELOOP` on one (with `O_PATH` too, open it), as
`execveat` with `AT_SYMLINK_NOFOLLOW` does. `O_CREAT | O_EXCL`, `mkdir` and
`rename` SHALL NOT follow a link in the last name.

#### Scenario: Same behavior as Linux
- **WHEN** a C program that makes, reads, follows, stats, lists, renames and removes links runs as a cell and on Linux on the same files
- **THEN** both print the same output

## MODIFIED Requirements

### Requirement: Names and metadata
The kernel SHALL implement `fstat` and `newfstatat` on files and directories
(and `stat`, `lstat` on x86_64), `faccessat`, `getdents64`, `mkdirat` (and
`mkdir`), `unlinkat` (and `unlink`, `rmdir`), `renameat`, `renameat2`
without flags or with `RENAME_NOREPLACE` (and `rename`), `getcwd` and
`chdir`. `getcwd` SHALL give a path of at most 4,096 bytes, the zero byte at
its end counted, and fail with `ENAMETOOLONG` for a longer one, as Linux
does.

#### Scenario: Removing a non-empty directory
- **WHEN** a cell removes a directory that still has entries
- **THEN** it receives `-ENOTEMPTY`

#### Scenario: A path too long to give
- **WHEN** a cell goes down one directory at a time and asks for its working directory where its path takes 4,096 bytes, and one directory further
- **THEN** it gets the first, and `-ENAMETOOLONG` for the second

### Requirement: libc startup and stdio calls
The kernel SHALL implement `mprotect` (writable and executable as the
requirement "Writable and executable memory" says), `prlimit64` and
`getrlimit`, `set_robust_list`, `fstat` and `newfstatat` of the standard
descriptors (character devices), `getuid`, `geteuid`, `getgid`, `getegid`, `getppid`,
`sigaltstack` and `madvise`, and SHALL decline `rseq` with `ENOSYS` without
reporting it. `futex` is specified by the `threads` capability.

#### Scenario: Relocation protection
- **WHEN** a static glibc program makes its relocated data read-only with `mprotect` at startup
- **THEN** the call succeeds and the program runs

#### Scenario: Writable and executable
- **WHEN** a cell asks `mprotect` for a writable and executable page it has
- **THEN** the call succeeds and the page becomes a write-or-execute page (spec `virtual-memory`), writing
