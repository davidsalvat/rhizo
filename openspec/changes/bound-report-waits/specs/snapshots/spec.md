## ADDED Requirements

### Requirement: Operations on a parked cell short of memory
A host operation on a parked cell whose tables do not fit in memory SHALL be
served once blocks under a balloon report give them room, within the bound of
that wait. What wakes the cell meanwhile SHALL NOT be lost. If its tables still
do not fit, the operation SHALL be refused and the cell SHALL stay parked,
waiting for what it waited for.

#### Scenario: Suspended during a report
- **WHEN** a parked cell is suspended while memory is short under a report, and its deadline passes before the first round is back
- **THEN** it is suspended, and once resumed it wakes as one never parked

#### Scenario: Woken by a socket during the operation
- **WHEN** a parked server is operated on while memory is short under a report, and it is woken as by a socket before the first round is back
- **THEN** the operation is done, and the server serves its next client

#### Scenario: Refused
- **WHEN** a parked server is suspended with memory full
- **THEN** the suspend is refused, and the server is still parked and serves once memory is back
