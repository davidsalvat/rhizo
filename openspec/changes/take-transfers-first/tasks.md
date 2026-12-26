# Tasks: take-transfers-first

- [ ] 1.1 The relay's file, and its place in `save` and `load` (design D1). Verify: host tests with a descriptor that gives or takes slowly while another request goes on, which fail before the change; a failed save gives no byte; the requirements of `scoped-transfers` hold.
- [ ] 1.2 The bound and the full disk (D1). Verify: host tests of both scenarios.
- [ ] 1.3 The `control` step: the operator is answered while a scoped client's `save` and `load` wait for it, which fails before the change; the kernel's limit is checked over the operator's own socket.
- [ ] 1.4 A scoped `save` and `load` of 16 and 128 MiB timed on KVM before and after, in the pull request.
