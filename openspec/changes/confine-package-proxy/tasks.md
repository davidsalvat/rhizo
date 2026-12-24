# Tasks

- [x] 1.1 The proxy as a child process: descriptors, the socket pair, the
  parent's checks of what it says. Verify: the proxy's host tests pass against
  the child; one that prints garbage, too much, or dies fails the build; the
  child ends when its parent is killed, also one that reads nothing from the
  pair; it has no controlling terminal
- [x] 1.2 The parent opens the connections, with its limits; `ureq` with our
  connector. Verify: host tests against a local TLS index, where a byte that is
  neither host and one connection too many each end the build
- [x] 1.3 Landlock, seccomp and the limits before the first thread. Verify: a
  host test that walks the code's one table of refusals, tries each entry in a
  confined child, among them `MSG_FASTOPEN` on a socket whose connection ended,
  `io_uring` and `F_SETOWN` naming the parent, and fails on an entry it has no
  attempt for; the child then serves a file and one from upstream. The file
  attempts succeed without the confinement
- [x] 1.4 The temporary file beside its final name. Verify: a download with
  only Landlock's first version of rules
- [x] 1.5 The refusal without Landlock and `--proxy-can-change-my-files`. Verify:
  host tests with what the kernel answers given; the flag shows in the output
  and in the audit log, and seccomp still refuses
- [ ] 1.6 The control step builds through the confined proxy on both
  architectures. Verify: CI, where the audit log says that the files were
  confined; what starting the proxy takes before and after in the pull request
