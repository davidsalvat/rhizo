## ADDED Requirements

### Requirement: Free blocks reported to the host
When the VM offers a virtio-balloon device with page reporting, the
kernel SHALL report 2 MiB blocks whose frames are all free and one of
which was freed since the block's last report, never on a timer: once
freed frames reach a threshold, the blocks that stayed free over the
whole period since the previous such report, and on the host's request,
all of them. It SHALL not hand
out a frame of a block under report until the device has used it, and
SHALL report nothing without the device.

#### Scenario: Freed blocks are reported once
- **WHEN** cells that touched 8 MiB end and a report runs twice
- **THEN** the first report names their four 2 MiB blocks and the second names none

#### Scenario: A reported block is allocated again
- **WHEN** a reported block's frames are allocated, written and read by a new cell
- **THEN** the cell reads what it wrote, and the block is reportable again once freed

#### Scenario: A reused block is not reported
- **WHEN** a block freed in one period is allocated and freed again in the next, and freed frames reach the threshold
- **THEN** the report leaves that block out and takes the blocks that stayed free, and it takes that block once a period passes without it being freed

#### Scenario: No device
- **WHEN** the VM has no balloon device
- **THEN** no report runs and frames are handed out as before

### Requirement: Frames under report count as coming back
An allocation of one frame, or a check of room, that finds frames short
while another CPU has blocks under report SHALL wait for the device to
use them, and SHALL be refused only if the device does not answer.

#### Scenario: Short of frames during a report
- **WHEN** another CPU holds blocks under report, and what is set aside for reserved cells grows past the frames left free
- **THEN** an allocation for a cell, one of frames set aside, one for the page cache and a check of room each wait for the report and succeed

#### Scenario: Served by the first round
- **WHEN** a report gives its blocks back in rounds, the others still out, and the first round gives a waiting allocation room
- **THEN** it succeeds before the report's last round
