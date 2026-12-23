# Tasks

- [ ] 1.1 The proxy as a child process: descriptors, the socket pair, the
  parent's checks of what it says. Verify: the proxy's host tests pass against
  the child; one that prints garbage, too much, or dies fails the build
- [ ] 1.2 The parent opens the connections, with its limits; `ureq` with our
  connector. Verify: host tests against a local TLS index, where a byte that is
  neither host and one connection too many each end the build
- [ ] 1.3 Landlock, seccomp and the limits before the first thread. Verify: a
  host test where the confined child tries each call of D4's table, among them
  `MSG_FASTOPEN` on a socket whose connection ended and `io_uring`, and reports
  each refusal, then serves a file and one from upstream; without the
  confinement the same attempts succeed
- [ ] 1.4 The temporary file beside its final name. Verify: a download with
  only Landlock's first version of rules
- [ ] 1.5 The refusal without Landlock and `--proxy-can-read-my-files`. Verify:
  host tests with what the kernel answers given; the flag shows in the output
  and in the audit log, and seccomp still refuses
- [ ] 1.6 The control step builds through the confined proxy on both
  architectures. Verify: CI; the time of a build before and after in the pull
  request
