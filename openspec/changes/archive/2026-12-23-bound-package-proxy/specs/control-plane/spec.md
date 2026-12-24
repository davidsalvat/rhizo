## ADDED Requirements

### Requirement: Received transfers are bounded
The host SHALL refuse a transfer from the kernel that brings more bytes than
the VM has memory, that sends nothing for a minute, or that takes longer in
all than a minute and 10 s for each MiB it brought.

#### Scenario: Endless transfer
- **WHEN** the VM's end of a save sends without end, stops without
  closing, or sends a byte now and then
- **THEN** the command fails, and holds no more than the VM's memory
