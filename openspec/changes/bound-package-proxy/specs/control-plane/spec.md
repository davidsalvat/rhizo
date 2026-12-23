## ADDED Requirements

### Requirement: Received transfers are bounded
The host SHALL refuse a transfer from the kernel that brings more bytes than
the VM has memory, or that sends nothing for a minute.

#### Scenario: Endless transfer
- **WHEN** the VM's end of a save sends without end, or stops without closing
- **THEN** the command fails, and holds no more than the VM's memory
