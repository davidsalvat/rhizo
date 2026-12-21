# Spec Delta

## ADDED Requirements

### Requirement: Accelerator section
A snapshot (format version 15) SHALL contain, for each of the cell's model
sessions, its label, model fingerprint, token ids, sampling state and its
KV frames by reference like other pages. A version 14 snapshot SHALL read
as having no sessions.

#### Scenario: Round trip
- **WHEN** a cell with two sessions is suspended, encoded, decoded and resumed
- **THEN** both sessions continue with the same tokens, and their KV frames are shared with the running copy rather than duplicated

#### Scenario: Version 14 file
- **WHEN** a file a version-14 kernel saved is loaded or upgraded
- **THEN** only its version changes, it has no sessions, and everything else it held reads as before

### Requirement: Messages waiting on sessions
A snapshot (format version 17) SHALL contain, for each model session,
the turns the cell sent that the kernel had not answered and the answers
the cell had not read, oldest first, within a channel queue's bounds; a
turn in flight whose answer the copy would never get SHALL be recorded
as failed. A cell loaded with its sessions bound SHALL find them as it
left them. A version 16 snapshot SHALL read as having none waiting.

#### Scenario: Turn queued at capture
- **WHEN** a cell sends a turn, is saved before the kernel takes it, and is loaded from the file with its accelerator bound
- **THEN** the turn is answered as it would have been, and an answer the cell had not read is read as before

#### Scenario: Version 16 file
- **WHEN** a file a version-16 kernel saved is loaded or upgraded
- **THEN** only its version changes, its sessions have nothing waiting, and everything else it held reads as before

### Requirement: Loaded snapshots carry no accelerator authority
A snapshot loaded from a file SHALL get no accelerator handle from its
contents. Its sessions SHALL be restored only for labels the host binds
to a handle it holds; other sessions SHALL read as closed and their KV
frames SHALL be dropped.

#### Scenario: Forged session
- **WHEN** a file claims a session on `gpu0` and is loaded without a binding
- **THEN** the cell runs, its session endpoint reads as closed, and the broker receives nothing
