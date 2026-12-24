# Tasks

Each group is a pull request, in this order, except that 7 and 9 wait for
what their titles say. No baseline value changes
without the maintainers' word, asked with the figures.

## 1. Mode bits at boot (D1, D2)

- [x] 1.1 `rhizo-core`: which bits a CPU gets and what it lacks, from the CPUID and capability values; verify host tests with the values of Zen 3, Zen 4, Zen 5, Ice Lake, Granite Rapids, a CPU with nothing, and Neoverse N1, N2 and V2
- [x] 1.2 Each CPU sets its bits at bring-up and `PMUSERENR_EL0 = 0`; verify an in-kernel test that reads them back on every CPU before and after cells ran, and one where a cell reads a performance counter and is killed
- [x] 1.3 The boot line; verify its words in host tests and the line in the console of `ktest-smp` on x86_64, whose emulated CPU lacks two, and that `boot.*` counts stay within their gates
- [x] 1.4 Timings before and after on a KVM runner (`cell.syscall_ns`, `cell.switch_ns`, `cell.run_us`), in the pull request; STIBP kept or limited by them

## 2. Host checks (D2)

- [x] 2.1 `cli/src/hostcheck.rs`; verify host tests on made-up trees: clean, each finding alone, a missing file
- [x] 2.2 `rhizo up` warns, `--production` refuses, both record to the audit log; verify a test that a refused start leaves no VM and that `rhizo audit verify` accepts the log
- [x] 2.3 `mem-merge=off` for QEMU; verify a test of the command line and the boot step on both architectures

## 3. Masked indices (D3)

- [x] 3.1 `masked` in `rhizo-hal`; verify a property test against the plain rule, and its assembly on both targets holds no branch
- [x] 3.2 A list, in the pull request, of the tables indexed by a cell's number, each through one lookup that masks; verify the scenario "Descriptor out of range"
- [x] 3.3 `cell.syscall_insns` and a call that takes a descriptor, before and after, on both architectures, in the pull request

## 4. Barrier between domains (D4, D9)

- [x] 4.1 The compare and the cold barrier; verify the four scenarios by counting barriers, on 1 and 4 CPUs, on both architectures
- [x] 4.2 `cell.switch_same_domain_ns` and `cell.switch_barrier_ns`; verify the scenario "Metrics present"
- [x] 4.3 `cell.switch_insns`, `cell.switch_domains_insns`, `cell.fork_insns` and `cell.resume_insns` within their gates; `cell.switch_ns` on each runner class CI gives, with the justification of its rise, in the pull request

## 5. Reports that reach whoever starts the VM, and buffers (D2, D5)

- [x] 5.1 The boot line says what is not visible to this kernel; `rhizo up` repeats it with what to do and records it, and a cell printing that very line changes nothing; verify the scenarios of "What the kernel misses reaches the host" (`--clear-buffers` is named from 5.4 on)
- [x] 5.2 Which CPUs leak buffers and whether they show the clearing, in `rhizo-core`; verify host tests with the values of the runners' CPUs, the EPYC 9V45 affected among them
- [x] 5.3 `VERW` before both returns and `HLT`, behind the flags word; verify, with the word forced, clearings counted on each kind of return on 1 and 4 CPUs, and unchanged `-icount` figures with it off
- [ ] 5.4 `rhizo up --clear-buffers`, named by the report of a hidden clearing; verify its scenario, and `cell.syscall_ns` with it on each runner class CI gives, in the pull request and `docs/security.md`

## 6. CPU sets on whole cores (D7)

- [x] 6.1 The warning and the refusal; verify host tests of both scenarios
- [x] 6.2 `--pin` on Firecracker, `core_scheduling=vcpu` on Cloud Hypervisor; verify a test of the thread names and of the command line, and a VM on each started with `--pin` on a KVM runner

## 7. Fewer indirect branches (D8), once `rhizo-abi` is quiet

- [ ] 7.1 Generics for `Sockets`, `Pager` and `FilePages`; verify gated counts on both architectures, timings on KVM runners, image size and reachable indirect branches before and after, in the pull request

## 8. Documentation

- [ ] 8.1 `docs/security.md`: *Speculation*, O3 and the inventory's row on predictors say what is closed and what D10 leaves open; `docs/cell-hierarchy.md`: one VM per tenant for tenants hostile to each other; verify the links check

## 9. Branch history (D6)

- [x] 9.1 AArch64: `CLRBHB` or Arm's loop in vectors of their own; verify the scenario, and unchanged `-icount` figures with it off; its text says that CI cannot time it
- [ ] 9.2 x86_64, open until somebody runs Rhizo on a machine that shows IBRS without `BHI_DIS_S` (an Ice Lake or Cascade Lake of one's own): Intel's short sequence, timed there first
