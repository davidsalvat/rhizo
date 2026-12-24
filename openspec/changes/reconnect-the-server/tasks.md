# Tasks

- [ ] 1. The control step runs cells that print while the server reads
  freely, slowly and not at all, and asks for `list` after: it fails before
  the fix. Verify: the `control` step on Firecracker and Cloud Hypervisor.
- [ ] 2. The kernel keeps records and output while its connection is lost
  (D2). Verify: `cargo check` and clippy of the control kernel on both
  architectures; the `control` step.
- [ ] 3. The server connects again and answers requests in flight (D1), and
  its queue is bounded (D3). Verify: `cargo test -p rhizo-cli -p xtask`.
- [ ] 4. The audit log says what may be lost (D4). Verify:
  `records_lost_with_a_connection_are_said`.
- [ ] 5. The check of task 1 passes on every VMM, with the log's lines.
  Verify: the `control` step in CI.
