# Tasks

- [x] 1. The `control` step runs cells that print without pause, with the
  server free, slow and stopped, and one that prints little beside them.
  Verify: it fails on Firecracker before the change.
- [x] 2. Output and records share the queue (D1). Verify: the four cases pass
  on Firecracker, Cloud Hypervisor and QEMU; `no_save_goes_unrecorded` passes.
- [x] 3. Nothing goes over the serial line after the first connection (D2).
  Verify: the same step, whose time no longer grows with the output.
- [x] 4. `cell.switch`, `cell.syscall` and the pipe counts are level with
  main. Verify: the instruction count jobs of the pull request.
