## ADDED Requirements

### Requirement: A lease lost and back
If the card loses its address and has one again before the kernel looks at its
link to the accelerator broker, and the broker has not proved itself on that
connection, the kernel SHALL open another connection and send the waiting turns
on it.

#### Scenario: Back before the link is looked at
- **WHEN** a turn waits for the broker's proof, the card loses its lease and has another before the link is looked at
- **THEN** the turn is answered
