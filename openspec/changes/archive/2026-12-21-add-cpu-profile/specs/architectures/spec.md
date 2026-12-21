## ADDED Requirements

### Requirement: CPU profile hooks on both architectures
Each architecture SHALL give, behind `arch`, the host's CPU features as
the eight feature words of `rhizo_cell::cpu`, whether it can hide
features from cells, and the means to answer a cell under its profile:
the ID register reads on AArch64, CPUID faulting on x86_64. The kernel
SHALL refuse a profile an architecture cannot keep rather than run the
cell seeing more than its profile.

#### Scenario: Both architectures
- **WHEN** the in-kernel CPU profile tests run on AArch64 and on x86_64
- **THEN** each finds its host features within its instruction-set table, and a `baseline` cell sees only what the profile allows or is refused with the reason
