## MODIFIED Requirements

### Requirement: Children made by a cell
A child made at a cell's request SHALL be its child: a fork of it, a copy
of a template it holds a control handle on, or a program from its own
files; with limits carved from its budget, egress within its own, a
loopback network of its own, and only the handles the request passes. The creator SHALL receive a control handle on it. A child
that would get no memory (`ENOMEM`), no CPU time (`ETIME`), or a channel
and no socket for it (`ENOBUFS`) SHALL be refused.

#### Scenario: Child spawned from inside
- **WHEN** a cell with the spawn right forks itself into a child with 16 MiB and egress `none`, passing one channel
- **THEN** the child runs with those limits and that egress, holds only that channel, and the parent holds a control handle on it

#### Scenario: A child that could not run
- **WHEN** a cell asks for a child with no memory, with no CPU time, or with a channel and no sockets
- **THEN** each request is refused with the error of what is missing, and no cell is made
