# Spec Delta

## ADDED Requirements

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
