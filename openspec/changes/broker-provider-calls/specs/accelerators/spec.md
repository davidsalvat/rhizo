# Spec Delta

## ADDED Requirements

### Requirement: Provider calls are independent
While the broker waits for a hosted model's answer on one session, it
SHALL go on answering every other session. An error of the provider, a
timeout or an answer without text among them, SHALL fail only the request
that met it: its session SHALL stay as it was before that request, and no
other session SHALL end.

#### Scenario: A provider that takes its time
- **WHEN** a provider holds back its answer to one session's turn and another session sends a turn
- **THEN** the second is answered first

#### Scenario: A provider's error
- **WHEN** a provider answers one turn with status 500 and answers the next
- **THEN** the first turn fails, the session's next turn is answered, and the sessions of other cells never end
