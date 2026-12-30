# Embed the programs a kernel's code names

## Why

Every benchmark kernel holds every test program but those of a list kept by
hand, `TEST_ONLY` in `kernel/build.rs`. A test program that is not added to it
makes the kernel's image larger, and the figures that depend on where the image
ends move with it (#1027). Some 45 programs no benchmark runs are in it today.

## What changes

- Benchmarks take a program with `program!("name")`. A benchmark kernel holds
  the programs named so and no other, and a wrong name does not compile.
- The control kernel looks names up when it runs (`rhizo run`), so it holds
  every program but those of the list, now for it alone. The names it accepts
  stay the same.
- In-kernel tests also look names up when they run: they run every program,
  many by a name in a table.

## Impact

- Specs: `benchmarks`.
- Code: `kernel/build.rs`, `kernel/src/cell/{agent,files}.rs`,
  `kernel/src/cell/bench/`, `kernel/src/workloads.rs`, `xtask/src/control.rs`.
