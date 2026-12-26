# Tasks

- [ ] 1.1 Leave PCIDs off unless the boot option `tags` asks for them.
  Verification: a host test of the option; the in-kernel tests on both
  architectures, with 1 and 4 CPUs; repeated boots of the in-kernel tests on
  KVM, with KPTI on and off.
- [ ] 1.2 Measure what it costs.
  Verification: times before and after, by turns on one machine, in the
  pull request; the instruction counts pass.
