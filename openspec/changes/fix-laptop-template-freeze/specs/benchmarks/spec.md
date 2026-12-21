# Spec Delta

## ADDED Requirements

### Requirement: Laptop template frozen asleep
The laptop workload SHALL freeze its `agent` template only once it
sleeps, so that every agent opened from it opens its session at once.

#### Scenario: Under emulation
- **WHEN** `cargo xtask --arch x86_64 bench --workload laptop` runs on QEMU TCG
- **THEN** every agent opens and the `rhizo-laptop` line is printed, whenever the template's slice ends
