## ADDED Requirements

### Requirement: Modules that could not run
The kernel SHALL refuse to add a module whose cell would get no memory
(`ENOMEM`), no CPU time (`ETIME`) or no socket for its channel
(`ENOBUFS`), its least limits counted. A module of files alone makes no
cell and SHALL NOT be refused for that.

#### Scenario: Nothing to run on
- **WHEN** an agent adds a module without least limits and asks for no memory, no CPU time or no sockets
- **THEN** each add is refused with the error of what is missing, and no cell is made

### Requirement: Built modules can be added as they are
`rhizo module build` SHALL write in the module's manifest least limits in
which its cell can serve its interface, so that an agent that asks for no
limits gets an answer. A manifest SHALL be able to say that a module needs
CPU time without a limit.

#### Scenario: No limits asked for
- **WHEN** an agent adds a module made by `rhizo module build` and asks for no limits
- **THEN** the module answers its first request
