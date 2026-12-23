# Tasks

## 1. After the protocol version is assigned

- [ ] 1.1 Protocol: `after` and `part`, and the largest row checked against
  the part's size. Verify: round trips and hostile bytes in the property
  tests of `rhizo-control`; the kernel refuses `after` around another
  request.
- [ ] 1.2 Kernel: parts of `list`, `grants` and `approvals`, plain and
  scoped, with one lookup table a part (D4). Verify: the `control` step
  runs enough cells with the longest labels and rules to pass 1 MiB, and
  finds every one of them once; on the kernel before the change the same
  `ps` is refused. The benchmark of D4 goes in the pull request.
- [ ] 1.3 Host: `ps`, `grants` and `approvals` ask in parts, and as before
  with a kernel of the version before. Verify with host tests against a
  stand-in for the kernel: a cell ends, starts and moves between two
  parts; cells that never stop starting; an empty part; a kernel of the
  version before.
- [ ] 1.4 `ps --tree` prints every row once (D3). Verify: a host test with a
  missing parent and with two cells that name each other.
- [ ] 1.5 Docs: `docs/cell-hierarchy.md` says what a listing shows.
