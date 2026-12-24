# Tasks

- [x] 1.1 Read the selectors and load null only if one is not 0; no write of the FS base for a thread pointer of 0; verify the register tests (`cargo xtask test --only ktest` and `ktest-smp`, x86_64) pass, and `a_copy_changing_its_thread_pointer_leaves_its_siblings` fails if a pointer other than 0 is not written
- [x] 1.2 The property the skipped writes rest on: a compile-time check of the GDT, every selector in FS and GS, and the GS base of cells set to 0; verify `a_cell_moves_no_segment` passes (`ktest`, `ktest-smp`)
- [x] 1.3 The metric `cell.switch_same_pointer_ns`; verify `cargo xtask bench` prints it
- [x] 1.4 Instruction counts on both architectures; verify `cargo xtask bench --icount-only --check` passes with the baseline unchanged
- [x] 1.5 `cell.switch_ns`, `cell.switch_domains_ns` and `cell.switch_untagged_ns` before `reset-user-registers`, on main and with this change, on an Intel and an AMD CPU under KVM; verify with one run of the `bench` workflow
