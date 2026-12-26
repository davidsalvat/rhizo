# Tasks

- [x] 1. The server connects again and answers the requests in flight (D1),
  and its queue is bounded (D2). Verify: `cargo test -p rhizo-cli -p xtask`.
- [x] 2. The audit log says what may be lost (D3). Verify:
  `records_lost_with_a_connection_are_said`.
- [x] 3. The `control` step keeps the audit log from being written while a
  client asks for lists, until the kernel ends the connection. Verify: on
  every VMM each request gets one answer, and over vsock some are errors and
  the log says that the server connected again. CI run
  of a3787eb (#686), on all four VMMs.
