# Tasks

- [x] 1.1 A null LDTR on every CPU, and `no_cpu_has_a_local_descriptor_table`; verify it passes in `cargo xtask --arch x86_64 test --only ktest` and `ktest-smp`
- [x] 1.2 The step `ktest-no-smap`, with 1 and 4 CPUs, loading the segment in FS and in GS; verify that it fails without 1.1 and passes with it
