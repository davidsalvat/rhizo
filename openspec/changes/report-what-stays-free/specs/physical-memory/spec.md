## MODIFIED Requirements

### Requirement: Free blocks reported to the host
When the VM offers a virtio-balloon device with page reporting, the
kernel SHALL report 2 MiB blocks whose frames are all free and one of
which was freed since the block's last report: once freed frames reach
a threshold, the blocks that stayed free over the whole period since
the previous such report, a period that lasts at least a second, and on
the host's request, all of them. It SHALL not hand out a frame of a
block under report until the device has used it, and SHALL report
nothing without the device.

#### Scenario: Freed blocks are reported once
- **WHEN** cells that touched 8 MiB end and a report runs twice
- **THEN** the first report names their four 2 MiB blocks and the second names none

#### Scenario: A reported block is allocated again
- **WHEN** a reported block's frames are allocated, written and read by a new cell
- **THEN** the cell reads what it wrote, and the block is reportable again once freed

#### Scenario: A reused block is not reported
- **WHEN** a block freed in one period is allocated and freed again in the next, and freed frames reach the threshold
- **THEN** the report leaves that block out and takes the blocks that stayed free, and it takes that block once a period passes without it being freed

#### Scenario: Two rounds within a second
- **WHEN** a workload frees more than the threshold, allocates it again and frees it again, twice within a second
- **THEN** the report at the second threshold takes none of its blocks, because the period has not lasted a second

#### Scenario: Memory that stays free while cells run
- **WHEN** cells that touched 32 MiB end, and other cells keep freeing more than the threshold every 100 ms without the VM going quiet
- **THEN** their blocks are reported between one and two periods of a second after they were freed

#### Scenario: No device
- **WHEN** the VM has no balloon device
- **THEN** no report runs and frames are handed out as before
