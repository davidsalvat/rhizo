# accelerators Specification

## Purpose

How cells use a model through the accelerator broker: who the kernel and
the broker accept at the other end, and what keeps the sessions of domains
and of VMs apart.

## Requirements

### Requirement: Both ends of the broker link prove themselves

The kernel and the accelerator broker SHALL each prove, once for each
connection and before any other exchange, that they hold a key made for
that VM, without sending the key. The broker SHALL serve nothing to a
client that did not, and the kernel SHALL send no request to a broker that
did not. A proof SHALL be of no use on another connection. The kernel
SHALL refuse accelerators if it has no hardware random source.

#### Scenario: A client without the key

- **WHEN** a program that does not hold the key connects to the broker and
  sends requests, with or without a wrong proof
- **THEN** the broker closes the connection, serves none of them, and
  opens no session

#### Scenario: A replayed proof

- **WHEN** a program sends on a new connection what a kernel sent on an
  earlier one
- **THEN** the broker closes the connection and serves nothing

#### Scenario: A false broker

- **WHEN** a cell sends a turn and what answers at the broker's address
  does not hold the key
- **THEN** the turn fails with `EIO`, and the kernel sent it no request, so
  no token of the turn

### Requirement: An end that does not prove itself costs little

Each side SHALL end a connection whose other end did not prove itself in
10 s, and the broker SHALL bound how many are proving themselves at once.
The kernel SHALL say on its console, once until a broker proves itself,
that the broker does not hold the key.

#### Scenario: A broker of another VM

- **WHEN** two turns in a row reach a broker that holds another key
- **THEN** both fail with `EIO`, and the console says once that the broker
  does not hold this VM's key

#### Scenario: A broker that says nothing

- **WHEN** a cell sends a turn and the broker accepts the connection and
  sends nothing
- **THEN** the turn fails with `EIO` after 10 s

#### Scenario: Many clients that prove nothing

- **WHEN** as many connections as the broker allows say nothing, and
  another one comes
- **THEN** that one is closed, a kernel that already proved itself is
  served, and a new one gets in once the time of the others is up

### Requirement: Sessions end with their connection

A broker's session SHALL be reached only from the connection that opened
it. When the connection ends, the broker SHALL close its sessions.

#### Scenario: Another connection's session

- **WHEN** a second connection that proved itself names a session of the
  first, with the first one's domain
- **THEN** it is answered `NoSession`, and the session goes on unchanged

#### Scenario: A connection ends

- **WHEN** a connection ends with sessions open
- **THEN** the broker holds none of them, and their device memory is free

### Requirement: Prompt caches kept apart

A prompt cache behind the broker SHALL NOT be shared between domains, nor
between two VMs or two boots of one. The broker SHALL refuse a local
server whose answers show that it reuses in one slot what another slot
computed.

#### Scenario: The same prompt in two VMs

- **WHEN** domain 1 of two VMs sends a hosted model the same prompt
- **THEN** the two requests carry different cache keys

#### Scenario: A slot changes hands

- **WHEN** a request to a local server takes a slot that last served
  another domain
- **THEN** the server computes the whole prompt

#### Scenario: A server that shares prompts

- **WHEN** the broker starts on a `llama-server` that keeps prompts in RAM
  or drafts tokens
- **THEN** it does not start, and says which option of the server to change

#### Scenario: Another server in its place

- **WHEN** the server restarts with other options while the broker runs
- **THEN** the broker checks it again after the first answer that shows
  it or the first request that fails, and refuses it if it shares prompts

### Requirement: A turn waits for the card's address

A turn that needs a connection to the broker while the network card waits
for an address SHALL wait for it, up to 120 s from the first turn that
waits, and only then fail with `EIO`. A cell suspended meanwhile SHALL keep
its turn, and its suspension SHALL NOT wait for the address.

#### Scenario: A turn without an address

- **WHEN** the card loses its lease and a cell sends the first turn of a
  link
- **THEN** the turn waits for the next lease and is answered

#### Scenario: An address lost before the turn

- **WHEN** the card has had no address for nearly 120 s as a session sends
  its first turn since
- **THEN** that turn may still wait 120 s

#### Scenario: Suspended without an address

- **WHEN** a cell is suspended while its turn waits for an address
- **THEN** the suspension does not wait for the broker, and the turn is
  answered once the cell is resumed and there is an address

#### Scenario: An address that does not come

- **WHEN** a turn has waited for an address for as long as it may
- **THEN** it fails with `EIO`, and a turn sent once there is an address is
  answered
