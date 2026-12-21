## ADDED Requirements

### Requirement: Free blocks reported to the host
When the VM offers a virtio-balloon device with page reporting, the
kernel SHALL report each 2 MiB block whose frames are all free and that
was allocated from since its last report, once freed frames reach a
threshold or on the host's request, never on a timer. It SHALL not hand
out a frame of a block under report until the device has used it, and
SHALL report nothing without the device.

#### Scenario: Freed blocks are reported once
- **WHEN** cells that touched 8 MiB end and a report runs twice
- **THEN** the first report names their four 2 MiB blocks and the second names none

#### Scenario: A reported block is allocated again
- **WHEN** a reported block's frames are allocated, written and read by a new cell
- **THEN** the cell reads what it wrote, and the block is reportable again once freed

#### Scenario: No device
- **WHEN** the VM has no balloon device
- **THEN** no report runs and frames are handed out as before
