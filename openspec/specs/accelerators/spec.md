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

### Requirement: Provider calls are independent
While the broker waits for a hosted model's answer on one session, it
SHALL go on answering every other session, those of the same connection
among them. A provider's error, a timeout or an answer it cannot read
SHALL fail only the request that met it, and SHALL end no session. The
same holds for a local model's server that the broker reaches over HTTP.

#### Scenario: A provider that takes its time
- **WHEN** a provider holds back its answer to one session's turn and a session of another domain sends a turn on the same connection
- **THEN** the second is answered first, and the first once its provider answers

#### Scenario: A provider's error
- **WHEN** a provider answers one turn with status 500 and answers the next
- **THEN** the first turn fails, the same session's next turn is answered, and the sessions of other domains never notice

#### Scenario: A local server that does not answer
- **WHEN** a local model's server fails one domain's turn while a turn of another domain waits for it
- **THEN** the first turn fails and may be sent again, and the second is answered with its session's context

#### Scenario: Closed while its provider thinks
- **WHEN** a cell closes a session whose turn is in flight
- **THEN** the broker answers the close at once, the late answer reaches nobody, and a copy forked from the session before the close goes on

#### Scenario: A warm-up that fails
- **WHEN** a session on a hosted model is forked and the provider fails the request that warms its cache
- **THEN** the copy is made and its turns are answered

### Requirement: What waits for providers is bounded
The calls in flight SHALL be bounded, in all and for each domain, and the
domains whose calls wait SHALL be served in turn. A kernel that takes no
replies SHALL hold up no other kernel's. The memory of the
requests that wait SHALL be bounded, for each session, for each domain and
in all; a request past a bound SHALL fail at once and end no session.

#### Scenario: One domain asks for too much
- **WHEN** one domain has more turns waiting for a provider than it may have in flight and another domain sends a turn
- **THEN** the other domain's turn goes to its provider at once

#### Scenario: One local model, many sessions
- **WHEN** one domain has many turns waiting for a local model that takes one at a time, and another domain has one
- **THEN** the other domain's turn is among the next two to run

#### Scenario: A kernel that does not read
- **WHEN** a kernel takes none of its replies and another kernel's turn is answered
- **THEN** the other kernel gets its answer, and the first one's connection is ended

#### Scenario: Too much waiting
- **WHEN** one domain's waiting requests take all the memory a domain may have there, and it sends one more that has to wait
- **THEN** that request fails, its session goes on, and a request of another domain may still wait

### Requirement: An answer that can be delivered
A turn that asks for more tokens than one answer carries SHALL fail with
`EINVAL` in its place among the session's answers, and SHALL leave
nothing. The broker SHALL refuse one whose answer no frame carries, and
no other session SHALL notice.

#### Scenario: More than an answer carries
- **WHEN** a cell sends a turn, one that asks for more tokens than an answer carries, and a third
- **THEN** it reads the first answer, then `EINVAL`, then the third answer, which is that of a session without the second

#### Scenario: One domain asks for more than a frame carries
- **WHEN** a turn whose answer no frame carries reaches the broker, and another domain sends a turn on the same connection
- **THEN** the first fails, and the second is answered

### Requirement: Hosted transcripts are bounded
A session on a hosted model SHALL count its transcript in its handle's
`accel.mem`, a byte for each byte; a request past it SHALL fail with
`EDQUOT`. The host memory of the transcripts and of the calls made with
them SHALL be bounded, for each domain and in all; a request past a bound
SHALL fail at once with `EIO`. The session SHALL go on as it was.

#### Scenario: A transcript past its handle's memory
- **WHEN** a turn and the answer it asks for would take a hosted session's transcript past its handle's `accel.mem`
- **THEN** it fails with `EDQUOT`, and a shorter one is taken

#### Scenario: One domain's transcripts
- **WHEN** the transcripts of one domain, copies made by forks among them, take all that a domain may hold, and it sends more
- **THEN** that request fails with `EIO`, and another domain's is taken

#### Scenario: All of them
- **WHEN** the transcripts of several domains take all that the broker may hold, and one of them then closes a session
- **THEN** a request refused before is taken

### Requirement: A failed turn leaves nothing
A turn that fails SHALL leave the session's context as it was before the
turn, in the broker, in the kernel and in a snapshot, whatever the
failure. A cell SHALL be able to send the same turn again, and the engine
SHALL then see its tokens once. When the broker lost the session, the
kernel SHALL put its context back before the next turn, from the token ids
it keeps; without them, every later turn on that session SHALL fail with
`EIO`.

#### Scenario: Sent again
- **WHEN** a provider fails a turn and the cell sends the same turn again
- **THEN** the provider's next request holds the turn's text once, and the answer is that of a session whose provider never failed

#### Scenario: Saved after a failed turn
- **WHEN** a cell is saved after a failed turn, loaded, and sends the turn again
- **THEN** its tokens are those of a cell whose turn never failed

#### Scenario: A lost device's context
- **WHEN** an engine loses its device during a cell's third turn and the cell sends that turn again
- **THEN** its tokens are those of a cell whose device was never lost

### Requirement: A lost context
No turn SHALL be answered without its session's context. While the broker
does not hold it whole, a turn SHALL wait for it or fail, once. A copy of
the cell SHALL have the same context, and a suspend SHALL NOT wait for it.

#### Scenario: Lost again on its way back
- **WHEN** the connection breaks while a context is put back, with a turn waiting behind it
- **THEN** the cell reads one failure, and the same turn sent again is answered with its context

#### Scenario: A context refused
- **WHEN** a session is loaded on a model that refuses its tokens
- **THEN** each of its turns fails with the broker's error

#### Scenario: Copied without its context
- **WHEN** a cell is forked while the broker does not hold its session's context
- **THEN** the copy's answers are those of a copy whose source lost nothing

#### Scenario: Suspended without its context
- **WHEN** a cell is suspended while its context is put back
- **THEN** it is suspended without waiting for the broker, and goes on with its context once resumed

### Requirement: A local server's slots are shared
While several domains have sessions on a local server, one that needs more
slots than its equal share SHALL NOT take them from a domain that holds no
more than its own share. A domain alone on the server SHALL be able to use
every slot.

#### Scenario: More contexts than slots
- **WHEN** one domain takes turns on more unlike contexts than the server has slots, and another domain has a session there
- **THEN** each turn of the other domain computes only what is new

#### Scenario: One more domain
- **WHEN** every slot is held, one domain holds a single one and another the rest, and a third domain sends its first turn
- **THEN** it takes a slot of the domain that holds the most

#### Scenario: Alone on the server
- **WHEN** the sessions of every other domain on the server ended
- **THEN** the domain left has as many contexts kept as the server has slots

### Requirement: One answer for each turn, in order
Each turn a cell sends on a model session SHALL get one answer or one
failure, in the order the turns were sent, however late the cell reads them.
The kernel SHALL take a turn only when the longest answer it may get has
room in the cell's queue. A cell that reads no answers SHALL stop at its
send, which waits or fails with `EAGAIN` as on any channel, once the queues
of its answers and of its turns are full; `poll` SHALL say when it may write
again. It SHALL hold up no other cell.

#### Scenario: Answers that do not fit together
- **WHEN** a cell sends five turns for the longest answer and reads after the last
- **THEN** it reads the five answers whole

#### Scenario: A cell that reads no answers
- **WHEN** a cell sends turns without reading until its queue takes no more, and then reads, or is copied, or is suspended, saved and loaded, and then reads
- **THEN** it reads one answer for each turn it sent, in order

#### Scenario: The broker goes with turns waiting
- **WHEN** the connection to the broker ends while queued turns wait for room
- **THEN** each of them fails with `EIO`, after the answers that came before, and a turn sent later is answered

#### Scenario: A cell that never reads
- **WHEN** a cell sends turns for ever and reads nothing
- **THEN** another cell's turns are answered, and the first can be suspended, resumed and ended, and its send fails with `EPIPE` once its handle is revoked

#### Scenario: A broker that says too much
- **WHEN** the broker answers a turn with more tokens than it asked for
- **THEN** the turn fails with `EIO`, the connection ends, and the next turn is answered on a new one
