## ADDED Requirements

### Requirement: The files of a cell, read by the host
The host SHALL be able to list the files of a running cell, in parts, with
their kinds and sizes, and to read at most 64 KiB of a regular file from an
offset. Neither SHALL follow a link, open a pipe or a device, change anything
in the cell, or occupy the kernel for longer than the bounds of lists in
parts, whatever the cell holds.

#### Scenario: A file read whole
- **WHEN** the host lists the files of a cell that wrote a file of 100 KiB, and reads it in two requests
- **THEN** the list has its size, and the bytes are those the cell wrote

#### Scenario: A link and a pipe
- **WHEN** the host asks to read a link of a cell to one of its files, and then a named pipe
- **THEN** both are refused with the reason, and the cell and the kernel go on

### Requirement: Reading files counts as a save
A listing or a read of a cell's files SHALL be refused to a scoped client
that may not save, and SHALL be in the audit log.

#### Scenario: A scope without the save right
- **WHEN** a client of a scope started without `--save` asks for a file of a cell in its subtree
- **THEN** the kernel refuses it

#### Scenario: The operator reads a file
- **WHEN** the host reads a file of cell 3
- **THEN** the audit log says that the host read files of cell 3
