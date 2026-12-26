# control-plane

## ADDED Requirements

### Requirement: Published ports in the audit log
The server SHALL add to the audit log a record when a port is published,
with its address, both ports and the cell, and one when it ends.

#### Scenario: Run and kill
- **WHEN** a cell is started with `--publish 8080:80` and killed
- **THEN** `rhizo audit tail` shows both, and `rhizo audit verify` passes

### Requirement: What the help says of publishing
The help of `--publish` SHALL say that any program and web page of this
machine can connect, and that what the cell answers leaves it whatever its
egress policy.

#### Scenario: Help
- **WHEN** `rhizo run --help` runs
- **THEN** its text on `--publish` names web pages, the egress policy, the default address and the form for a browser on Windows
