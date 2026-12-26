# Spec Delta

## MODIFIED Requirements

### Requirement: Refused clones
A `clone` or `clone3` that would create a process SHALL return
`-ENOSYS` in a cell not allowed processes, and in any cell when it
shares memory without `CLONE_VFORK` or `CLONE_THREAD`. Flags of neither
a thread nor a process (spec `linux-abi`), a `clone3` size below 64
bytes or unsupported nonzero `clone3` fields SHALL return `-EINVAL`; an
unmapped `clone3` argument block `-EFAULT`; no room for one more thread
or process `-EAGAIN`.

#### Scenario: Process clone
- **WHEN** a cell not allowed processes calls `clone` without `CLONE_VM`
- **THEN** it receives `-ENOSYS` and no thread or cell is created

#### Scenario: Shared memory without vfork
- **WHEN** a cell allowed processes calls `clone` with `CLONE_VM` and neither `CLONE_VFORK` nor `CLONE_THREAD`
- **THEN** it receives `-ENOSYS` and nothing is created
