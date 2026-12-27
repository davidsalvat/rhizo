# Proposal

## Why

A full CI run takes about 15 minutes (52109654614: 15.2, 52107123684: 13.7),
and 59 to 62 minutes of machines. Its length is that of its longest job:

- **Firecracker, 14.3 min**: its VMs share a tap device, so its steps run one
  after another.
- **Part 2 of the QEMU tests, 11.7 min**: it ends with the host tests (6.5
  min), which the quick checks of the same run already run, with more set
  (`RHIZO_LLAMA`).
- **Part 1, 11.2 min**: the tests on `q35` start when all others have ended.
- The parts are dealt by times taken on an ARM64 runner.

## What Changes

- Each group of tests on Firecracker and Cloud Hypervisor has a machine of its
  own: `ktest` (Firecracker only, as before), `ktest-smp`, `control`.
- `ci --no-host` leaves the host tests out, and CI's parts use it.
- The steps on `q35` run beside the others, in the last part.
- The parts are dealt by times taken on the runner in use.
- The host tests are built with light optimization.

Every test still runs in each run, on the same VMMs and numbers of CPUs.

## Impact

- Specs: `developer-feedback`.
- Code: `xtask/src/{lib,parts}.rs`, `.github/workflows/ci.yml`, `Cargo.toml`.
- A run uses 5 machines for the two KVM VMMs instead of 2; each more costs some
  2 minutes to set up and build.
