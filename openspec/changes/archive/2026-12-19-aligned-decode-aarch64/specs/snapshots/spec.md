## ADDED Requirements

### Requirement: Snapshot records decoded a word at a time
On resume, the kernel SHALL read a snapshot's state, its threads' records
and its page records a whole word per field on both architectures, also
where the kernel is built with strict alignment (AArch64), whatever the
alignment of the snapshot's bytes in memory. Every value decoded SHALL be
what the little-endian bytes at its place give, for every input, and
malformed snapshots SHALL be refused or contained as before, never a
panic.

#### Scenario: Same values as the bytes
- **WHEN** snapshots are decoded from random, tampered and well-formed bytes
- **THEN** every state word, every thread's identifier, wait, registers and deadline, and every page record's address, size, permissions and frame equal what reading the bytes one at a time gives, and no input makes decoding panic

#### Scenario: Same values at every alignment
- **WHEN** a record is read from random buffers of every length at every source offset modulo 8
- **THEN** each field equals the byte path's value at that offset, and a record that does not fit is refused, never read

#### Scenario: Lazy resume on AArch64
- **WHEN** `cell.resume_insns` is measured on AArch64 under `-icount`
- **THEN** it is at or below 2,700 instructions (5,305 before this change)
