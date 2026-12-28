## ADDED Requirements

### Requirement: Room for what a snapshot brings back
Before it decodes any of a snapshot, a resume, or a load as a template, SHALL
set aside in one step the kernel memory that all it decodes takes: files,
sockets, handles, turns, signals, threads and place in the tree. Without that
memory it SHALL be refused, the snapshot as it was and nothing counted, and it
SHALL succeed later once there is room. What was set aside and not taken SHALL
go back on every way out.

#### Scenario: Resumed without room
- **WHEN** a suspended cell with files is resumed, lazily or eagerly, while another cell holds all the memory cells may take, and again once that cell ended
- **THEN** the first resume is refused and what is set aside is as before it, the second gives the cell with its files, and at no time is less memory free than is set aside

#### Scenario: Loaded as a template without room
- **WHEN** a snapshot with files is loaded as a template without room for them, and again once there is
- **THEN** the first load is refused, the second gives a template, and every frame comes back once it is dropped

### Requirement: Room for what a snapshot is written with
A suspend and a save SHALL set aside in one step, before they write, the
kernel memory that what they write takes. Without it they SHALL be refused,
and the cell SHALL go on as it was.

#### Scenario: Suspended without room
- **WHEN** a cell with files is suspended while another cell holds all the memory cells may take, and again once that cell ended
- **THEN** the first suspend is refused and the cell goes on, the second gives its snapshot, and its files are whole after a resume

### Requirement: File data held once after a resume
A cell resumed lazily SHALL hold the data of its files once, whether or not
all its pages came back: its snapshot SHALL keep only what the pages still
pending need.

#### Scenario: Files of a cell with pages pending
- **WHEN** a cell with files is loaded from bytes and resumed lazily, and most of its pages are still pending
- **THEN** the kernel holds its file data once, and its pages still come back as they are touched
