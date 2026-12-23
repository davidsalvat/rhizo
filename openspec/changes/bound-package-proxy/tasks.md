# Tasks

- [x] 1.1 One deadline per request, the end of a build, one request upstream,
  the typed page. Verify: host tests with a silent index, a client that reads
  slowly, a build ended in the middle of a file, and one past its time
- [x] 1.2 The log's limits. Verify: a host test floods it with and without a
  token
- [x] 1.3 `until`'s deadline and line limit. Verify: a host test with a builder
  that prints without a newline and one that is silent
- [x] 1.4 The size and stall limits of a received transfer. Verify: a host test
- [ ] 1.5 The script waits for a file as long as the build lasts. Verify: the
  control step's builds pass; the wait itself is the host's deadline (1.3)
