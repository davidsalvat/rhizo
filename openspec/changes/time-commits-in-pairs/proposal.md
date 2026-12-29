# Time two commits in pairs

## Why

Every paired run so far came from a workflow written for it on a branch of
its own. And a pair as built cannot tell a loss from a change of place: where
the linker puts the functions moves `cell.run_us` by up to 26 % with the same
code. #1080 read 7 % slower that way and took a day to clear.

## What Changes

- A workflow started by hand times two commits in turns on four machines:
  the whole benchmark, and the cells' figures again with every function on a
  line of 64 bytes, where three orders of the same code read within 1 % for
  `cell.run_us`.
- `bench/README.md` says how to read it, its limit, and which figures stay
  unsteady.

The kernels that ship are not aligned: on `amd-epyc-7763` it made
`cell.switch_untagged_ns` 2 to 7 % slower, and the code grows by 68 KiB.

## Impact

- Specs: `benchmarks`.
- Code: `.github/workflows/pairs.yml`, `bench/README.md`. No gate and no
  baseline changes.
