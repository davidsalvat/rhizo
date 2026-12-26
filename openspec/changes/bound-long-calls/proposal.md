# Proposal

## Why

A system call runs to its end with interrupts masked, and some do as much
work as the cell asks for. Until such a call ends, its CPU runs no other
cell, and a host operation that takes the cell waits for it (issue #619).
Measured there on KVM: one request held for 71 to 107 ms by a `getrandom`
of 32 MiB. With one CPU the host waits even for calls of cells it does not
ask about, as the host runs on that CPU too.

Reading every call found others the issue does not name: `mmap` and
`mprotect`, which zero all they map, `mmap` of a file, and the last `close`
of a large file.

## What Changes

- **Pieces.** A call whose work grows with an argument does one bounded
  piece, then looks whether its CPU is wanted: by the host, or by other
  cells because the time slice is over. If so it gives up the CPU and goes
  on when the cell runs again. The program sees one whole call.
- **One mechanism**, the progress in `Thread::done` that blocking and
  volume writes already use, marked so that a signal does not end the call.
- **Freeing whole.** The blocks of a file that lost its last name are freed in
  one go: 3.1 ms at most, as a cell's files hold 256 MiB at most.

## Impact

- Affected specs: `scheduling`.
- Affected code: `rhizo-abi` (the calls, delivery of signals), `rhizo-cell`
  (`space`, choosing threads), the kernel's slices and gangs, suspend. The
  snapshot format stays as it is.
- Not covered: #549, whose fix stays with its owner; the end of a cell with
  much memory (#628) and the first copy of one loaded from a file (#629).
