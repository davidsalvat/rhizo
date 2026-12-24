# Proposal: built-modules-answer

## Why

A module made by `rhizo module build` ends as soon as an agent adds it. Its
manifest names no least limits, and the Python client asks for none, so the
module's cell gets 0 bytes, 0 CPU time and 0 sockets. The kernel makes it all
the same; it ends before it can open its channel, and the agent sees `EPIPE`,
which says nothing of the cause. A plain `spawn` through the kernel endpoint
has the same hole.

## What changes

- `rhizo module build` writes `[min_limits]`: 32 MiB, no limit on CPU time and
  two sockets, what `rhizo chat` gives `python`. `cpu` may be `unlimited`.
- The kernel refuses an `add` or a `spawn` whose child could not run, with an
  error number for each thing missing; the Python client puts it in words, and
  can now ask for CPU time.

## Impact

- Specs: `cell-modules`, `cell-hierarchy`.
- Code: `kernel/src/cell/{asks,children,modules}.rs`, `cli/src/{build,module}.rs`,
  `cells/python/rhizo_module.py`.
- No change to the control protocol or the snapshot format.
- Modules built before have no least limits: they are refused with the reason
  until they are built again, unless the agent asks for limits itself.
