# Delta for Accelerators

## ADDED Requirements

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
between two VMs or two boots of one.

#### Scenario: The same prompt in two VMs

- **WHEN** domain 1 of two VMs sends a hosted model the same prompt
- **THEN** the two requests carry different cache keys

#### Scenario: A slot changes hands

- **WHEN** a request to a local server takes a slot that last served
  another domain
- **THEN** the server computes the whole prompt
