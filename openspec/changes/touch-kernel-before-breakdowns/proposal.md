# Read the kernel's pages before a breakdown

## Why

The host maps a page of a VM's memory at its first use. When a breakdown is
the first to use a page of the kernel's own image, the part that touches it
reads microseconds more, by where the linker put things and not by what the
kernel does. `breakdown.cpython_cold.fault_us` read 2.6 to 4.4 us on one
kernel and 8 to 33 us on another with the same instruction counts; with every
page of the image read first, both read 2.4 to 3.1 us on three machines.

## What Changes

- Before each breakdown the profile kernel reads one word of every page of
  its own image.

## Impact

- Specs: `profiling`.
- Code: `kernel/src/cell/bench/profile.rs`, `bench/README.md`.
- `fault`, `syscall`, `frames` and `lock` of the breakdowns read lower than
  before. They are not gated, and no baseline moves.
