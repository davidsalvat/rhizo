# Spec delta: control-plane (take-transfers-first)

## ADDED Requirements

### Requirement: The relay takes a transfer's bytes first
The kernel SHALL NOT wait for the descriptor of a scoped client. `rhizo
scope` SHALL have every byte of a `load` before it asks the kernel for it,
and SHALL take a `save` from the kernel whole before it gives its client a
byte of it. It SHALL keep them in a file that no path names and only its user
can read. The client SHALL get its reply once its descriptor took the last
byte, and no byte of a `save` that failed.

#### Scenario: A descriptor that gives slowly
- **WHEN** a scoped client loads from a pipe that gives a byte now and then
- **THEN** the kernel is not asked for the load, and the operator's requests and the client's own are answered meanwhile

#### Scenario: A descriptor nobody reads
- **WHEN** a scoped client saves a cell with 16 MiB into a pipe it does not read
- **THEN** the operator's next request is answered, and the pipe gives the whole file, then the client its reply, once it reads

### Requirement: Scoped transfers are bounded
No transfer over a scoped socket SHALL be larger than the VM's memory. A
`load` that announces more SHALL be refused before a byte of it is read, and
a `save` that brings more SHALL fail. So one `rhizo scope` holds at most 4
times the VM's memory on the host's disk. When the host cannot store a
transfer's bytes, that transfer SHALL fail with the reason, and no other
request.

#### Scenario: A load larger than the VM
- **WHEN** a scoped client announces a load of a byte more than the VM's memory
- **THEN** it is refused with both sizes, and nothing was read from its descriptor

#### Scenario: A full disk
- **WHEN** the host's disk takes no more bytes during a scoped `load` or `save`
- **THEN** that request fails and says so, its client gets no byte, and a smaller transfer after it succeeds

### Requirement: Scoped transfers leave room for the audit log
Scoped transfers SHALL leave at least 256 MiB free on the file system of the
state directory, where the audit log is, but for the MiB each is at. One that
would leave less SHALL fail with that reason.

#### Scenario: Room for the audit log
- **WHEN** a scoped client's transfer comes to where less than 256 MiB would be left free beside the audit log
- **THEN** it fails and says so, its client gets no byte, and its file is gone; and one that starts then is refused before a byte is read

## MODIFIED Requirements

### Requirement: Scoped transfers end
A scoped transfer SHALL end, and its listener, its thread and the client's
descriptor with it, when the client disconnects, when the kernel closes its
connection or replies before the relay has moved every byte, and when the
relay has answered the client, whatever the client's descriptor does. A
`load` whose descriptor ends before the announced size SHALL fail with an
error that says so. One `rhizo scope` SHALL run at most 4 transfers at once
and refuse more.

#### Scenario: A pipe that never gives a byte
- **WHEN** a scoped client loads from a pipe nobody writes to, then disconnects
- **THEN** the transfer ends, and `rhizo scope` holds no thread or descriptor more than before it

#### Scenario: A short file
- **WHEN** a scoped client announces a load of 1 MiB and its descriptor ends after 1,000 bytes
- **THEN** the load is refused, saying how many bytes came of how many, and the kernel was not asked
