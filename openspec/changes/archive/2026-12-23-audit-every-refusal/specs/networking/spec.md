## MODIFIED Requirements

### Requirement: Egress denials are audited
Each refusal by an egress policy or the deny floor SHALL be counted in an
audit record naming the cell, its domain, the destination and the protocol.
The first four different destinations of a cell in a second SHALL each be
recorded at once, with a count of their repeats after the second; the others
SHALL be counted in one record that names the last.

#### Scenario: Denial storm
- **WHEN** a cell with egress `none` tries 10,000 connections to the outside in one second and the audit ring has room
- **THEN** the host's audit log holds at most nine records for that second, whose counts add up to 10,000

#### Scenario: A harmless attempt first
- **WHEN** a cell is refused 192.0.2.1:80 and then 198.51.100.7:443 in the same second
- **THEN** the log names both
