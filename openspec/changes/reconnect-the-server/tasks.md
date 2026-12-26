# Tasks

- [x] 1. The server connects again and answers the requests in flight (D1),
  and its queue is bounded (D2). Verify: `cargo test -p rhizo-cli -p xtask`.
- [x] 2. The audit log says what may be lost (D3). Verify:
  `records_lost_with_a_connection_are_said`.
- [ ] 3. The `control` step keeps the audit log from being written while a
  client asks for more than the kernel's queue holds. Verify: on every VMM
  with vsock each request gets one answer, and the log says that the server
  connected again. With a serial line alone this check and those of cells that
  print are skipped, and the step says so.
