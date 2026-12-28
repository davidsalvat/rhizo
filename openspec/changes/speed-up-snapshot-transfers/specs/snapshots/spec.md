## MODIFIED Requirements

### Requirement: Snapshot files
The exported form of a snapshot (the bytes that leave the kernel, as a
file) SHALL stand alone and end with the CRC-32C of everything before it.
Decoding a file whole, as the host's tools do, SHALL check its header
(magic, version, architecture), then its checksum, then the rest. It SHALL
refuse a damaged or cut file with a checksum error, and one of another
format version by its version. Page sizes are recorded per page (4 KiB or
2 MiB, the same on both architectures).

#### Scenario: Damaged or cut file
- **WHEN** one byte after the header of an exported snapshot is changed, or its last byte is cut
- **THEN** decoding fails with a checksum error

#### Scenario: Errors in order
- **WHEN** an exported snapshot of another version, or of another architecture, is decoded
- **THEN** decoding fails with the version or architecture error, not a checksum error

## ADDED Requirements

### Requirement: Checksum first in a load
A load in the kernel SHALL check the checksum before the header and the
rest, of the file and of each member of a subtree's file.

#### Scenario: Errors in order in a load
- **WHEN** a load reads a file, or a subtree's file, whose header names another version or another architecture
- **THEN** it is refused by the version or the architecture if the checksum is right, and with a checksum error if it is not
