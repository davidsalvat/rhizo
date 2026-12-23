# Tasks

## 1. Protocol version 8

- [x] 1.1 Protocol: `from` and `part`, and the largest row checked against
  the part's size. Verify: round trips and hostile bytes in the property
  tests of `rhizo-control`; the kernel refuses `from` around another
  request.
- [x] 1.2 Kernel: parts of `list`, `grants` and `approvals`, plain and
  scoped, with the lookup of D4. Verify:
  - the `control` step runs enough cells with the longest labels and rules
    to pass 1 MiB, and finds every one of them once; on the kernel before
    the change the same `ps` is refused;
  - an in-kernel test holds all memory: a part is refused and nothing
    panics. With 200 KiB free, three rows are listed, and 5,000 come in
    smaller parts, each once;
  - the measurement of D4 (one part, plain and scoped, and the whole listing)
    goes in the pull request with the figure it gives for 65,536 cells. A
    part above 10 ms there changes the lookup first.
- [x] 1.3 Host: `ps`, `grants` and `approvals` ask in parts, and as before
  with a kernel of the version before. Verify with host tests against a
  stand-in for the kernel: a cell ends, starts and moves between two
  parts; cells that never stop starting; a part with no row that goes on; a kernel of the
  version before.
- [x] 1.4 `ps --tree` prints every row once (D3). Verify: a host test with a
  missing parent and with two cells that name each other.
- [x] 1.5 Docs: `docs/cell-hierarchy.md` says what a listing shows.
