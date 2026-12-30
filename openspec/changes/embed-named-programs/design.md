# Design: embed the programs a kernel's code names

## D1. One static per program, reached by a macro

`build.rs` writes a `static` with the bytes of each program, and `program!`
with one arm per name. The compiler leaves out the statics nobody uses, so no
list says what a benchmark needs. `include_bytes!` at each use would do that
too, but might leave a copy of the program for each use.

Functions that got a name get the bytes and the name now.

## D2. Kernels that get names when they run

`find_image` names every static, so a kernel that has it holds them all. Only
the test kernels and the control kernel are built with it. For the control
kernel, the programs of `NOT_IN_CONTROL` stay empty files, which read as not
built. That is the old list without `peers`, which the control kernel had.

## D3. What it does to the figures

The x86_64 release kernels, before and after:

| Kernel | Programs | Bytes |
|---|---|---|
| Benchmarks | 76 to 30 | 16,739,624 to 14,136,872 |
| Control | 75, the same ones | 15,578,432 to 15,574,000 |

The code stands elsewhere in memory, so figures move with it. The whole
benchmarks of both commits on the same machines are task 1.3.
