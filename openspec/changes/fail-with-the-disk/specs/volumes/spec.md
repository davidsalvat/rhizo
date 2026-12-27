# Spec delta: volumes (fail-with-the-disk)

## ADDED Requirements

### Requirement: A failed flush is everybody's in doubt
When a flush of the disk fails, whoever asked for it, every volume with
blocks written, or on their way to the disk, that no commit made durable yet
SHALL fail as after a failed request of its own, and so SHALL the write of
the store's table under way. A flush that succeeds SHALL make nothing durable
in the kernel's eyes before every flush that was in flight with it has ended.
A volume with nothing on its way to the disk SHALL go on.

#### Scenario: Another volume's flush takes the error
- **WHEN** the host loses blocks of a commit, reports that to a flush of another volume or of the table at any point of the commit, lets the volume's own flush succeed, and loses power
- **THEN** the cell's `fsync` had returned `EIO`, or its changes are there when the volume is attached again

#### Scenario: A volume's flush takes the table's error
- **WHEN** the host loses blocks of a volume being made, reports that to a flush of another volume, and lets the flushes of the table succeed
- **THEN** the request to make it fails, and the store holds the table as before or the new one, whole

#### Scenario: Nothing on its way
- **WHEN** a flush of one volume fails while another has every commit acknowledged
- **THEN** the other's calls go on, and its next `fsync` returns 0 with its changes durable
