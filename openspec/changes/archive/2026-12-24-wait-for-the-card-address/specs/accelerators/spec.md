# Delta for Accelerators

## ADDED Requirements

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
