# Tasks

- [x] 1.1 Kernel: the refusals. Verify: the `control` step, over a scoped
  socket, asks for a promoted cell with `run`, `load` and `fork`, and forks a
  running cell the operator gave the policy to: each is refused as `denied`
  and makes nothing. It then ends that cell's parent, and the cell runs on as
  a root.
