# Spec Delta

## ADDED Requirements

### Requirement: Clients do not wait for each other
The background server SHALL NOT wait for a client to read. It SHALL keep
16 MiB that a client has not read. Past that, new output of cells SHALL be
lost for that client only, which is told how many bytes. It closes the
connection of a client that leaves 32 MiB of replies unread. Every request
SHALL get a reply or an error while its connection is open.

#### Scenario: A client stops reading
- **WHEN** a client watches a cell that prints without end and stops reading
- **THEN** other clients get their replies, and the audit log its records, as before

#### Scenario: A slow client reads on
- **WHEN** that client reads again, over 16 MiB behind
- **THEN** it gets the output up to 16 MiB, how many bytes were lost after it, and then the cell's end

#### Scenario: An unreadable reply
- **WHEN** the server cannot read the kernel's reply to a request
- **THEN** the client that sent the request gets an error
