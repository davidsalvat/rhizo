# Tasks

- [ ] 1.1 `module load` runs the warm-up of a module that asks for it, with the
  deadline, the limits and the check of files. Verify: the control step loads
  one that works, one that ends, one that hangs and one that changes a file
- [ ] 1.2 `module build` saves at `ready`, after the token's end, and discards
  the warmed cell. Verify: the control step shows that a mark left in memory by
  an import during the build is not in the file
- [ ] 1.3 `module review` and `module list` tell the two kinds apart. Verify:
  host tests with a manifest of each
- [ ] 1.4 The time of `module load` before and after, for a small package and
  for the largest that builds, in the pull request; `add` and fork unchanged in
  the benchmarks
