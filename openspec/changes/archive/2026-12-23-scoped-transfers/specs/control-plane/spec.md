# Spec Delta

## MODIFIED Requirements

### Requirement: Scoped host access
`rhizo scope N --socket PATH` SHALL serve on PATH requests limited to
`N`'s subtree: the kernel SHALL refuse any whose target is outside it,
that moves a cell out of it, or that widens a policy or a limit. A cell
loaded suspended under a parent in the subtree SHALL count as inside it
before it resumes, and still after a resume whose placement is refused,
which SHALL NOT leave it running outside that parent.

#### Scenario: Out of scope
- **WHEN** a client of a socket scoped to cell 3 kills cell 3's child, then asks to kill cell 9 of another domain
- **THEN** the first succeeds and the second is refused, and cell 9 runs on

#### Scenario: A loaded cell before it resumes
- **WHEN** a client of a socket scoped to cell 3 loads a suspended cell under cell 3
- **THEN** it can list, save, resume and kill it, and a client of a socket scoped to another cell is refused each

#### Scenario: A loaded cell whose placement is refused
- **WHEN** a client of a socket scoped to cell 3 loads a cell under cell 3 with more memory than cell 3 may give, and resumes it
- **THEN** the resume is refused, and the same client still lists the cell, suspended, and kills it

## ADDED Requirements

### Requirement: Scoped transfers
A scoped client SHALL NOT choose where the kernel connects. `rhizo scope`
SHALL open the listener of each `save` and `load` itself, put its own
address and token in the request, and copy the bytes between it and a file
descriptor the client passes with the request; a transfer request without
one SHALL be refused. The audit record of a scoped transfer SHALL name the
address and port, never the token.

#### Scenario: A client names an address
- **WHEN** a scoped client saves a cell of its subtree, naming a listener of its own, and passes a descriptor
- **THEN** the listener gets no connection, the descriptor holds the file, and the audit record names the relay's address and port

#### Scenario: No descriptor
- **WHEN** a scoped client asks for a `save` and passes no descriptor
- **THEN** it is refused with the reason, and the kernel gets no request

### Requirement: Scoped transfers end
A scoped transfer SHALL end, and its listener, its thread and the client's
descriptor with it, when the kernel's connection closes, when the kernel
replies, and when the client disconnects, whatever the client's descriptor
does. A `load` whose descriptor ends before the announced size SHALL fail
with an error that says so. One `rhizo scope` SHALL run at most 4
transfers at once and refuse more.

#### Scenario: A pipe that never gives a byte
- **WHEN** a scoped client loads from a pipe nobody writes to, then disconnects
- **THEN** the transfer ends, and `rhizo scope` holds no thread or descriptor more than before it

#### Scenario: A short file
- **WHEN** a scoped client announces a load of 1 MiB and its descriptor ends after 1,000 bytes
- **THEN** the load is refused, saying how many bytes came of how many

### Requirement: Minimum transfer rate
The kernel SHALL end a `save` or a `load` that moves less than 1 MiB in
10 s before its last byte, and reply that it stalled.

#### Scenario: One byte at a time
- **WHEN** the host's end of a `load` sends one byte every 9 s
- **THEN** the load is refused within 20 s and the next request is served
