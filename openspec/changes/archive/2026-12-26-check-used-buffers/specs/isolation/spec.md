## ADDED Requirements

### Requirement: Devices hand back only what they hold
A virtio driver SHALL take a used entry only if it names the first
descriptor of a buffer offered to that queue and not handed back since.
Any other entry SHALL free no buffer, deliver no bytes and answer no
request. The network card, control channel and balloon drivers SHALL pass
over it; the disk driver SHALL give the device up.

#### Scenario: Transmit buffer still in use
- **WHEN** every transmit buffer is with the device and it writes used entries that name none of them
- **THEN** no further frame is accepted, and none is written over one the device holds

#### Scenario: Receive queue
- **WHEN** a device writes used entries with numbers out of range, or in the middle of a chain, between two frames
- **THEN** the driver hands on the two frames and nothing else

#### Scenario: Free page report
- **WHEN** a report is with the device and the device writes a used entry that names another descriptor
- **THEN** the report counts as not answered, and its blocks are not handed out
