# Tasks

## 1. Change

- [x] 1.1 Proposal, design (decisions of the coordinator recorded as such) and the `comparisons` delta; verify `openspec validate add-vm-comparison --strict`

## 2. The agent

- [x] 2.1 `cells/c/agent_state.c` and its line in `cells/expected.rs` (D2); verify the differential check on a Linux host (`cargo xtask check`) and `cargo xtask test --only ktest` on both architectures
- [x] 2.2 In-kernel test in `kernel/src/tests/libc.rs`: the agent answers on its host input, answers with the same digest after a suspend and a lazy resume, and its copies of a frozen template answer (D3, D7); verify `cargo xtask test --only ktest` on both architectures

## 3. Rhizo's side

- [x] 3.1 `bench=compare` and `mib=N` boot options (D6); verify `cargo test -p rhizo-core options`
- [x] 3.2 `kernel/src/cell/bench/compare.rs`: cold start, request, suspend, resume, fork of 1, 10 and 100 copies with a `rhizo-mark compare-fork-N` and the kernel's bytes per cell, every sample printed (D6, D9, D10, D11); verify `cargo xtask compare --vmm qemu-microvm` (without KVM) prints every Rhizo figure for both state sizes
- [x] 3.3 Marks read the VMM's PSS (D10); verify `cargo test -p xtask pss`

## 4. Firecracker's side (needs KVM: a run of `compare.yml`)

- [x] 4.1 Cold start, request and full snapshot of the agent as a Linux guest's `/init` (D3, D4, D8, D12)
- [x] 4.2 Diff snapshot on boots with dirty-page tracking (D13)
- [x] 4.3 Restore until the answer (D12)
- [x] 4.4 Fork of 1, 10 and 100 restores with their summed PSS (D10, D11); verify 4.1 to 4.4 by a run of `compare.yml` on the branch with every Firecracker figure present

## 5. Tooling

- [x] 5.1 `cargo xtask compare`: both sides, `compare-results.json`, the Markdown table, `--vmm`, `--runs` (D14); verify `cargo test -p xtask versus` (parsing, summaries, the table with missing figures)
- [x] 5.2 `.github/workflows/compare.yml`: weekly and `workflow_dispatch`, KVM, the artifact and the run's summary, no gate, no `bench/baseline.json` (D5); verify `actionlint` (in `cargo xtask check`) and one run on the branch

## 6. Results

- [x] 6.1 `docs/comparison.md`: method, the table of one full run with its runner class and date, the reading (wins and losses); verify the figures against the run's `compare-results.json` and the docs CI job

## 7. Later (optional)

- [ ] 7.1 gVisor: `runsc checkpoint` and `restore` of the same agent (D15)
- [ ] 7.2 A CPython variant of the agent where CPython is built (D15)
- [ ] 7.3 Parallel Firecracker restores, and a Rhizo VM with one vCPU per host core (D11, D15)
- [x] 7.4 A Rhizo snapshot exported to a file, beside Firecracker's file (D15, D17)
  - As run: `compare` run 51923940109 on `5067891`; the file rows for
    both sides at 16 and 128 MiB, every answer with the agent's digest;
    `docs/comparison.md` and the README lead with them.

## 8. Checks

- [x] 8.1 Verify `openspec validate add-vm-comparison --strict`, `cargo xtask check`, `cargo xtask ci` on AArch64, and CI on each pull request
