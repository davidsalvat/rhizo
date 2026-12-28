## ADDED Requirements

### Requirement: Volume metrics
`cargo xtask bench` SHALL report `volume.hit_insns` (a cached 4 KiB
read), `volume.read_us` (one from disk), `volume.fsync_us` (a 4 KiB write
and `fsync`), `volume.read_mib_s` and `volume.write_mib_s` (64 MiB in
order) and `volume.attach_ms`, on both architectures.

#### Scenario: Metrics present
- **WHEN** `cargo xtask bench` runs a `bench-cell` kernel with a disk
- **THEN** the results contain these metrics, and no gated metric of boot, system calls, switches, files in memory or forks regressed
