# Spec delta: control-plane (requests-leave-the-cpu)

## ADDED Requirements

### Requirement: Requests leave the CPU to cells
However many requests of the host arrive, the kernel SHALL answer them for at
most 2 ms, and the one it is at, before cells that are ready have the CPU for
the length of a slice. A cell whose wait ended,
or whose deadline passed, SHALL count as ready at once.
Requests that wait SHALL be answered in the order they came. While no cell is
ready on any CPU, requests SHALL be answered without that limit.

#### Scenario: Requests that never stop
- **WHEN** two cells compute, and there is always one more request for the kernel to answer
- **THEN** each time requests took 2 ms a slice of a cell runs before the next one is answered, and both cells advance

#### Scenario: Requests with short pauses
- **WHEN** a cell computes, and the host sends 1 ms of requests, pauses until the kernel looked once, and goes on so
- **THEN** the cell has a whole slice after each 2 ms of requests

#### Scenario: A cell a request woke
- **WHEN** every cell waits, and among requests that never stop one ends a cell's wait
- **THEN** that cell runs once requests took 2 ms

#### Scenario: A sleep that ends meanwhile
- **WHEN** the only cell sleeps, and its sleep ends among requests that never stop
- **THEN** the cell runs once requests took 2 ms, though no other cell was ready

#### Scenario: Cells on other CPUs only
- **WHEN** the only ready cell has CPUs of its own, and there is always one more request
- **THEN** the cell runs for the length of a slice each time requests took 2 ms

#### Scenario: Nothing to run
- **WHEN** every cell waits for something, and 1,000 requests arrive at once
- **THEN** they are answered one after another, without a pause

### Requirement: A scope's requests do not hold up other cells
Whatever the clients of a scoped socket ask for, and over however many
connections, a cell outside the scope's subtree that is ready SHALL wait no
longer than "Requests leave the CPU to cells" allows.

#### Scenario: A busy scope beside another tenant
- **WHEN** a scope's clients keep as many requests on their way as they can, and a cell of another domain computes
- **THEN** that cell runs a slice after at most 2 ms of requests and the one being answered

### Requirement: Scopes share the way to the kernel
The server of `rhizo up` SHALL have at most 16 requests of scoped clients on
their way to the kernel, those of all scopes together. As one is answered, the
next SHALL be of the scope whose turn it is among those that wait, in the
order that scope's requests came. A request that waits SHALL NOT be refused
for it, and the server SHALL read no more from its client's connection until
it was sent. One scope SHALL have at most 8 of the 16.

#### Scenario: A scope whose requests are answered late
- **WHEN** a scope's clients have sent all the requests they can, the kernel answers none of them yet, and a client of another scope sends a `list`
- **THEN** the `list` is sent and answered at once

#### Scenario: A scope that asks once
- **WHEN** one scope keeps more requests waiting than fit, over several connections, and a client of another scope sends one
- **THEN** that one is sent as soon as a place is free, before any more of the first scope's

#### Scenario: Every request is answered
- **WHEN** a client sends 1,000 requests without reading, then reads
- **THEN** it gets 1,000 replies in order, none of them a refusal for having sent too many

#### Scenario: The connection to the kernel ends meanwhile
- **WHEN** scoped requests wait for their turn, and the server's connection to the kernel ends
- **THEN** each gets a reply or an error, and requests sent after the server connected again are answered

### Requirement: The operator does not wait for scopes
Requests that are not scoped SHALL NOT count towards the 16 of the scopes nor
wait for a turn. An operator's request SHALL find at most 16 scoped requests
before it, whatever scopes' clients do.

#### Scenario: Ending a cell while a scope is busy
- **WHEN** scopes' clients keep as many requests waiting as they can, and the operator kills a cell
- **THEN** at most 16 scoped requests are answered between the time the server gets the kill and the time the kernel does it

### Requirement: Connections of a scope are bounded
One `rhizo scope` SHALL serve at most 64 connections at once. It SHALL answer
one more with an error that says so and close it, and SHALL serve new ones
once others closed.

#### Scenario: One connection too many
- **WHEN** 64 clients are connected to a scoped socket and another connects
- **THEN** it gets the error and the end of the connection, the 64 go on, and after one of them leaves a new client is served
