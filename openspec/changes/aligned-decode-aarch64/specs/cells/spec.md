## ADDED Requirements

### Requirement: Program headers read a word at a time
When it validates an executable, the kernel SHALL read the fields of each
ELF program header a whole word per field on both architectures, also
where it is built with strict alignment (AArch64), whatever the alignment
of the file in memory. The image or error a file parses to SHALL be the
same as reading its bytes one at a time gives, for every input.

#### Scenario: Same result at every alignment
- **WHEN** valid and hostile ELF files, truncated anywhere and with random program-header counts, are parsed from all eight alignments in memory
- **THEN** each parses to the same image or the same error at every alignment, and none makes parsing panic

#### Scenario: Spawn on AArch64
- **WHEN** `cell.spawn_insns` is measured on AArch64 under `-icount`
- **THEN** it is lower than the 7,010 instructions measured before this change
