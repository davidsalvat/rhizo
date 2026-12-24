# Tasks

1.3 needs the memory rule of `finite-default-limits`.

- [x] 1.1 Module files of wheels: written, read and checked. Verify: host tests
  with a wheel changed, missing, added and out of order, a length past the end,
  and two files made from one lockfile that are equal
- [x] 1.2 `rhizo_build.py` installs from written wheels, with the two waits of
  D2. Verify: the control step loads a module whose tree is the builder's
- [x] 1.3 `module load` as in D2 and D4. Verify: the control step loads one that
  works, one that ends after it printed the right `tree`, one whose import ends
  its cell, one that hangs, one whose wheels or
  import do not fit the memory it may take, and one whose manifest names another
  tree, whose import must leave no mark; after each the VM's cells and free
  memory are as before (CI run 51509485972 of #625, also for 1.4 and 1.5)
- [x] 1.4 `module build` as in D3. Verify: the control step shows that an import
  never runs in the builder, and that one that changes a file fails the build
- [x] 1.5 `module review`, with `--files`, and `module list` tell the two kinds
  apart. Verify: host tests with a file of each; a file built before still loads
- [x] 1.6 The time of `module load` and the file's size before and after, for a
  small package and numpy, on both architectures, with everything D8 leaves out
  but numpy's import, in the pull request; `add` and fork unchanged in the
  benchmarks
