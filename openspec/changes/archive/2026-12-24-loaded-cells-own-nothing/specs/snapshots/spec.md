## ADDED Requirements

### Requirement: Bytes name no parked socket
The record of a parked socket SHALL lead to it only in the snapshot the
kernel holds of the cell suspended there. A snapshot read from bytes SHALL
name no parked socket, whatever its records say.

#### Scenario: Parked record from bytes
- **WHEN** a snapshot with a parked record is exported and decoded
- **THEN** the decoded snapshot's record has the same family, type, state, address and options, and names no parked socket
