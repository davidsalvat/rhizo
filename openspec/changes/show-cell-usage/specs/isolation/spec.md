# isolation

## ADDED Requirements

### Requirement: Use is the host's to see
No file, call or message of a cell SHALL show the use of another cell, or that
its own is counted. The memory, files, sockets, descriptors and sessions
shown to a scoped client SHALL NOT depend on the cells of another domain.

#### Scenario: Shared frames
- **WHEN** a scoped client asks for the memory of a copy of a published template, and then another domain makes and ends ten copies of it
- **THEN** the figure is the same before, during and after
