# Tasks

- [ ] 1. The server connects again and answers the requests in flight (D1),
  and its queue is bounded (D2). Verify: `cargo test -p rhizo-cli -p xtask`.
- [ ] 2. The audit log says what may be lost (D3). Verify:
  `records_lost_with_a_connection_are_said`.
- [ ] 3. The `control` step keeps the audit log from being written while a
  client asks for more than the kernel's queue holds. Verify: every request
  gets one answer on every VMM, and on those with vsock the log says that the
  server connected again.
