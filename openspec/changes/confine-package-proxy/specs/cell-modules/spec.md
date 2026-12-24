## ADDED Requirements

### Requirement: The package proxy is confined
The package proxy SHALL run in a process of its own that, before it reads
from a builder or an index, gives up opening any file but its cache's, every
other program and process, its terminal, and every way to open a connection.
It SHALL NOT hold or be able to open the control socket, the audit log or the
operator's keys, nor be able to leave a process behind, and SHALL end when the
process that started it ends or the build does.

#### Scenario: The proxy tries what it does not need
- **WHEN** code inside the proxy's process opens the operator's home, makes a file there readable to others, connects to the control socket or to another host, sends a datagram, signals its parent, starts a program or copies itself into another process
- **THEN** each is refused, and serving a pinned file still works

#### Scenario: The process that started it is killed
- **WHEN** `rhizo module build` is killed while its proxy serves a file
- **THEN** the proxy's process ends too

### Requirement: Hosts that cannot confine the proxy's files
On a host that cannot keep the package proxy from the operator's files a
build SHALL fail, unless the operator accepts that with an option named for
it. The rest of the confinement SHALL hold even then, and the output and the
audit log SHALL say that the option was given.

#### Scenario: A host without the file rules
- **WHEN** `rhizo module build` runs on a kernel without the file rules it needs
- **THEN** it fails before the builder starts, naming what is missing and the option that accepts it

### Requirement: Connections of the package proxy
Every connection of the package proxy to the outside SHALL be opened by its
parent process, to the configured index or file host only, and bounded in
number and in time. The proxy SHALL name which of the two it wants, never a
host, a port or an address.

#### Scenario: A proxy that asks for more
- **WHEN** the proxy's process asks for something other than the two hosts, or for more connections than a build may open
- **THEN** no connection is opened and the build fails
