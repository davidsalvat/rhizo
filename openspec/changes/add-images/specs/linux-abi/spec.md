# linux-abi

## ADDED Requirements

### Requirement: Calls on symbolic links
`readlink` and `readlinkat` SHALL give a link's target, cut at the buffer's
size, and `EINVAL` for what is no link. `lstat`, `newfstatat` and `statx`
with `AT_SYMLINK_NOFOLLOW` SHALL describe the link itself, `openat` with
`O_NOFOLLOW` SHALL fail with `ELOOP` on one (with `O_PATH` it opens it), and
`getdents64` SHALL give its type as `DT_LNK`. `O_CREAT | O_EXCL`, `mkdir`
and `rename` SHALL NOT follow a link in the last name.

#### Scenario: Same behavior as Linux
- **WHEN** a C program that reads, follows, stats, lists, renames and removes links runs as a cell and on Linux on the same files
- **THEN** both print the same output

## MODIFIED Requirements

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
