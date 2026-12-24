## ADDED Requirements

### Requirement: A pending call never changes files

A system call that waits or is cut SHALL move bytes only to or from the file
its descriptor named when the call was made. When another thread closes or
replaces that descriptor, the call SHALL end with the count of the bytes it
moved, or with `EBADF` if it moved none.

#### Scenario: A socket takes the number of a pipe
- **WHEN** a thread waits in a `write` to a full pipe, and another closes the pipe's descriptor and opens a socket that gets the same number
- **THEN** the `write` returns the bytes the pipe took, or `EBADF`, and the socket gets none

#### Scenario: A call made after the replacement
- **WHEN** a thread makes its `write` after another replaced the descriptor with `dup2`
- **THEN** the bytes go to the new file
