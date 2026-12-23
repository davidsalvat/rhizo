## ADDED Requirements

### Requirement: The package proxy is confined
The package proxy SHALL run in a process of its own that, before it reads
from a builder or an index, gives up every file but its cache and what name
lookup reads, every program and process, and every connection but TCP to the
ports of its index and name lookup. It SHALL NOT hold or be able to open the
control socket, the audit log or the operator's keys. On a host that cannot
confine it the build SHALL fail unless the operator asks for an unconfined
proxy.

#### Scenario: The proxy tries what it does not need
- **WHEN** code inside the proxy's process opens the operator's home, connects to the control socket, starts a program or connects to another port
- **THEN** each is refused, and serving a pinned file still works

#### Scenario: A host that cannot confine it
- **WHEN** `rhizo module build` runs on a kernel without the network rules it needs
- **THEN** it fails before the builder starts, naming what is missing
