# Change: pass-on-ready-cells

## Why
The boot CPU answers the requests cells send to the kernel. A cell that is
ready meanwhile should not depend on it while other CPUs idle.

## What changes
- A cell that is ready while the boot CPU answers requests is taken by an idle
  CPU.

## Impact
- Specs: `scheduling` (one requirement modified).
- Code: `kernel/src/cell/asks.rs`.
