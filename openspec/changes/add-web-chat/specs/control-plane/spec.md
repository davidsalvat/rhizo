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

### Requirement: Only the cell's own files
A listing SHALL name the views of other cells' files, the volumes and
`/run/rhizo` in a cell's tree as what they are, and neither a listing nor a
read SHALL go into them.

#### Scenario: A view of a cell outside the scope
- **WHEN** a client of a scope with `--save` asks for a file through a view that a cell of its subtree holds of a cell outside it
- **THEN** it is refused, and the listing of the directory names the view as one

### Requirement: Listing files that change
Over one listing of a directory in parts no name SHALL come twice, and a name
that is there from the first part to the last SHALL come.

#### Scenario: Names made and removed between parts
- **WHEN** a cell makes some files and removes others between two parts of a listing of its directory
- **THEN** every file that was there throughout is listed once, and none twice

### Requirement: Files when memory is short
The kernel SHALL have the room for a part before it reads it. When memory is
short a part SHALL be smaller, and when there is no room for anything the
request SHALL be refused and the kernel keep running.

#### Scenario: Little memory left
- **WHEN** cells have taken nearly all memory and the host reads a file of one
- **THEN** it gets the file in more parts or a refusal for want of memory, and the cells run on

### Requirement: Reading files counts as a save
A listing or a read of a cell's files SHALL be refused to a scoped client
that may not save, and SHALL be in the audit log.

#### Scenario: A scope without the save right
- **WHEN** a client of a scope started without `--save` asks for a file of a cell in its subtree
- **THEN** the kernel refuses it

#### Scenario: The operator reads a file
- **WHEN** the host reads a file of cell 3
- **THEN** the audit log says that the host read files of cell 3
