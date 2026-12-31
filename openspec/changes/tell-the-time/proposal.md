# Telling cells the time

## Why

The kernel's realtime clock starts at 0 when the VM boots, so a cell says it is 1 January 1970. A chat that runs `new Date()` answers with that date, certificates look not yet valid, and files that a program dates itself are wrong.

## What Changes

- `rhizo up` puts the host's time on the kernel's command line (`time=MS`), and the kernel counts from it.
- Without the option the epoch is the boot, as today. In-kernel tests and benchmarks do not give it.

## Impact

- Specs: `linux-abi`.
- Code: `rhizo-core` (`options`), `kernel` (`cell/services.rs`), `xtask` (`vmm.rs`, which starts the VM of `rhizo up`).
