# Tasks

- [ ] 1.1 The proxy as a child process: descriptors, the pipe, the parent's
  checks of what it says. Verify: the proxy's host tests pass against the
  child; one that prints garbage, too much, or dies fails the build
- [ ] 1.2 Landlock, seccomp and the limits before the first thread. Verify: a
  host test where the confined child tries each thing the spec names and
  reports each refusal, then serves a file; without the confinement the same
  attempts succeed
- [ ] 1.3 The refusal on older kernels and `--unconfined-proxy`. Verify: a host
  test with the kernel's version given
- [ ] 1.4 The control step builds through the confined proxy on both
  architectures. Verify: CI; the time of a build before and after in the pull
  request
