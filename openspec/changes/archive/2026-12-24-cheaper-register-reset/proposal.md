# Proposal

## Why

`reset-user-registers` made every switch between cells 70 to 290 ns slower
on x86_64 (`cell.switch_ns`: 204 to 278 ns on a Xeon 6973P-C, 160 to 346 on
an EPYC 9V45), and main's timing gate is red for it. Its design said that
the time had not been measured. Timed part by part, nearly all of it can go
without giving up the guarantee.

## What Changes

- The segment selectors are read when a CPU changes cell, and null is
  loaded only if one is not 0.
- The FS base is not written again for a thread pointer of 0. It still is
  for the same pointer other than 0, which costs 22 to 65 ns more: between
  copies of one template, and between any two runs of one program (design
  D3).
- Every CPU sets the GS base that cells run with to 0 as it starts, instead
  of trusting the value it finds.
- A new metric, `cell.switch_same_pointer_ns`, shows what remains.

## Capabilities

### Modified Capabilities

- `isolation`: a cell loads only the kernel's segments.

## Impact

`kernel/src/arch/x86_64/{user,cpu}.rs`, the hostile cell `registers`, the
cell benchmarks. AArch64 is not affected.
