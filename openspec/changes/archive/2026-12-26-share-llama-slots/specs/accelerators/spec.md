# Spec Delta

## ADDED Requirements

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
