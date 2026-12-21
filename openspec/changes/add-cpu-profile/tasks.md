# Tasks

## 0. Design

- [x] 0.1 Proposal, design and delta specs; verify `openspec validate add-cpu-profile --strict`

## 1. Library

- [x] 1.1 `rhizo-cell`: `cpu.rs` with `Profile`, `Name`, `Features`, the instruction-set tables and baselines of both architectures, resolving, `loaded`, the missing names, and `cpuid` (D1, D3, D5); `Cell::cpu`, `host` by default (D2); verify `cargo test -p rhizo-cell cpu`

## 2. Kernel

- [ ] 2.1 `arch` on both architectures: host features, whether features can be hidden (`MSR_PLATFORM_INFO` bit 31 on x86_64), `cpu_view` (CPUID faulting per CPU, written on change), the profile in `UserFault::emulate` (`MIDR_EL1` and `REVIDR_EL1` zero under `baseline`; `CPUID` at `#GP` answered under faulting) (D3); `kernel/src/cell/cpu.rs` with `Host::set_cpu_profile`; one call each in `slice.rs`, `gang.rs` and `children.rs`; verify `cargo xtask check`
- [ ] 2.2 `kernel/src/tests/cpu.rs` and the `cpuview` cell: what a cell sees under each profile, the refusal without CPUID faulting, the profile of a child (D7); verify `cargo xtask test --only ktest` on both architectures

## 3. Snapshot

- [ ] 3.1 `rhizo-snapshot`: format version 18, the tree section's `cpu` part, `set_cpu`, the profile in `Snapshot::cell`, the upgrade from 17 (D4); verify `cargo test -p rhizo-snapshot`
- [ ] 3.2 The kernel records the resolved profile after each capture and refuses at restore what it cannot keep (D4, D5); in-kernel tests of the profile across suspend, resume, fork and template copies, and of a refused load; verify `cargo xtask test --only ktest` on both architectures

## 4. Control plane

- [ ] 4.1 `rhizo-control`: `Run::cpu_profile` in the trailing flags byte of version 6 (D6); verify `cargo test -p rhizo-control`
- [ ] 4.2 `rhizo run --cpu-profile`, the profile set at `run`, the refusals at `run`, `resume` and `load` with their messages (D5, D6); verify `cargo test -p rhizo-cli` and the `control` test step

## 5. Benchmarks

- [ ] 5.1 `cargo xtask bench --icount-only` on both architectures before and after: no instruction count moves beyond its threshold, `cell.snapshot_bytes` grows by 40 bytes (D3, D4); figures in the pull request
