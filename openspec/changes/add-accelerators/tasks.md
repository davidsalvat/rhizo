# Tasks

This change is designed first and holds no code yet. Its phases come
after `add-cell-hierarchy` phase 2 (handles and channels), in order, each
with its own tests (hostile ones included) and benchmarks. A phase that
is to be archived on its own is first split into its own change (design
D11).

## 0. Design

- [x] 0.1 Proposal, design (options, numbers, sources, decision table) and delta specs; verify with `openspec validate add-accelerators --strict`
- [x] 0.2 The user's decisions on the open choices (recommended architecture, the cross-domain override, phase order); verify by recording them in the proposal and `openspec validate add-accelerators --strict`

## 1. Phase A: broker and model sessions (no GPU)

- [x] 1.1 New crate `rhizo-accel`: frames with checked decoding, sessions, rights, budgets carved like `rhizo-cap`'s, the model fingerprint (D3, D4, D5); a row in `xtask/src/deps.rs` and in the code map of `AGENTS.md`; verify `cargo test -p rhizo-accel` (properties: decoding never panics on any bytes, budgets never exceed the parent's, rights never grow)
- [x] 1.2 `AcceleratorLink` in `rhizo-hal` and `testing::FakeAccelerator` (toy model, deterministic KV bytes, prefill counter, device memory limit, injected failures) (D4); verify `cargo test -p rhizo-hal fake_accelerator`
- [x] 1.3 The broker `rhizo accel` in `cli/` with the `fake` engine and the llama.cpp adapter, and `xtask` running it with a tiny GGUF model on the CPU (D3, D4); verify `cargo test -p rhizo-cli accel` and a host test against `llama-server`
- [x] 1.4 The kernel's link over the card, accelerator handles with `infer` and `stats`, `/run/rhizo/accel/<label>` endpoints in `rhizo-abi`, budgets `accel.mem` and `accel.sessions` (D3, D5); verify `cargo test -p rhizo-abi accel` and the in-kernel `a_cell_chats_through_its_accelerator` and `no_handle_no_accelerator` on both architectures
- [x] 1.5 Protocol version 6: `rhizo up --accelerator`, `rhizo accel ls`, `rhizo run --accel`, grants and revocations audited (D10); verify `cargo test -p rhizo-control` and the `control` test step on both architectures
- [x] 1.6 Benchmarks `accel.token_rtt_us` and `accel.session_open_us` on QEMU, Firecracker and Cloud Hypervisor (D13); verify `cargo xtask bench` with no regression on CPU metrics
  - [x] The `accel bench` cell, the `rhizo-accel` line of `bench-cell`, the reference timed against the broker called directly from the host (`accel.*/direct/host`), and the broker and the kernel's link with Nagle's algorithm off (a token took 44 ms, a delayed acknowledgement, before); verified with `cargo xtask bench` on QEMU microvm (x86_64, TCG), and no instruction count moved beyond one clock tick on either architecture
  - [x] The figures of Firecracker and Cloud Hypervisor from the `bench` workflow on main (this needs KVM and a tap device). Every run on main since 1.6 measures them, as `cargo xtask bench` prints them with the other timings (the `bench-medians` annotation is cut short, so they are read from the job's table). The medians on the runner class gated in CI, `intel-xeon-6975p-c`, over its four runs (50675122251, 50679294446, 50682078673, 50725192674), in µs:

    | | session open | token |
    |---|---|---|
    | Firecracker | 96.4 | 89.2 |
    | Cloud Hypervisor | 101.1 | 92.8 |
    | QEMU microvm | 75.9 | 69.9 |
    | the broker called from the host | 46.6 | 40.8 |

    They differ between runner classes, as every timing does: Firecracker's token takes 83 µs on `amd-epyc-9v74-80-core-processor` (three runs) and 138 µs on `amd-epyc-7763-64-core-processor` (three runs).
  - [x] Their entries in `bench/baseline.json` (decided by the coordinator): `accel.token_rtt_us` gated on QEMU microvm and q35, Firecracker and Cloud Hypervisor, its `ci` defaults the medians of the four `intel-xeon-6975p-c` runs above, with class entries at the medians of each runner class that has entries of its own (`intel-xeon-6975p-c`, and `amd-epyc-7763-64-core-processor` over runs 50671296075, 50687053865 and 50723458235), so that no gated class is compared with another's figures; `accel.session_open_us` ungated in `ci`, as it includes the broker's `Open` on the host and one run of three on `amd-epyc-7763` took 2.1 times its median; verified with `cargo xtask bench --from <bench-results.json> --env ci --check` on runs of both classes (no accelerator metric regresses)
- [x] 1.7 What 1.5 left: `rhizo grant accel` through the handle commands, and refused accelerator grants audited like other refused grants (D10); verify `cargo test -p rhizo-cli` and the `control` test step on both architectures. (`--accel-time` is recorded on the handle and enforced by the broker's shares, task 4.5; `load --bind-accel`, tasks 2.4 and 2.5)

## 2. Phase B: fork, KV tiers, snapshots (no GPU)

- [x] 2.1 The neutral KV block container and the content index keyed by domain (D7); verify `cargo test -p rhizo-accel kv` (properties: export then import gives the same tokens; no lookup crosses domains)
- [x] 2.2 Session fork through the engine (llama.cpp sequence copy) and through export and import (D6); verify the in-kernel `forked_sessions_continue_without_prefill` with the fake (nothing prefilled again for the forks), and llama.cpp's fork in the host test against `llama-server` (`accel_llama_server_reuses_its_prompt_cache`, with `RHIZO_LLAMA`): in-kernel tests run against the fake broker `xtask` starts, and a `llama-server` broker in a VM step would add its download to every in-kernel run
- [x] 2.3 Tier 1: evicted KV written into the cell's frames, charged to `accel.kv_host`, shared within a domain, never across (D7, D9), and the benchmark `accel.kv_shared_bytes` (D13, moved from 2.6 by the coordinator); verify the in-kernel `kv_frames_shared_within_a_domain` and `kv_frames_never_shared_across_domains`, and `cargo xtask bench`
  - [x] The spec and design: blocks of their own frames, the index by domain, charging in full to each cell, the index's reference dropped with the last holder, no snapshot format change (D7, "What task 2.3 does"); verify `openspec validate add-accelerators --strict`
  - [x] The kernel's part and the benchmark; verify the in-kernel `kv_frames_shared_within_a_domain` and `kv_frames_never_shared_across_domains` (`ktest` and `ktest-smp`, both architectures), and `cargo xtask bench` (`accel.kv_shared_bytes`)
- [x] 2.4 Snapshot format version 15 with the accelerator section, version 14 read, loaded sessions bound only by the host (D10); verify `cargo test -p rhizo-snapshot` (`accel_section_round_trip`, `version_14_has_no_sessions`, `loaded_sessions_need_a_binding`, hostile properties)
- [x] 2.5 Save and load across `rhizo down` and `rhizo up` without re-prefill, and re-prefill on a broker with another fingerprint (D6, D7); verify the `control` test step (`accel.resume_prefill_tokens` is 0)
  - [x] The broker's part: `Export`, `Exported` and `Import` frames (version 3 of `rhizo-accel`'s frames), the fake's export and import of its KV records as engine-neutral blocks, refusals that change nothing; verify `cargo test -p rhizo-accel`, `cargo test -p rhizo-hal fake_accelerator` and `cargo test -p rhizo-cli accel` (`accel_sessions_move_between_brokers_without_prefill`, `accel_imports_keep_to_their_session`)
  - [x] The kernel's part: each session's token ids kept, its KV exported into frames on capture and imported on restore into the v15 section, re-prefill from the tokens where the broker refuses the blocks, as D10 lays out (decided by the coordinator); verify the in-kernel `suspended_sessions_resume_without_prefill` and `sessions_past_the_export_deadline_resume_by_prefill` (`ktest` and `ktest-smp`, both architectures)
  - [x] Snapshot format version 17 (decided by the coordinator): the turns and answers waiting on each session, version 16 read as none; the sessions of a cell loaded from bytes restored under the handles the host binds (`Host::resume_bound`), the KV range dropped from any loaded snapshot; verify `cargo test -p rhizo-snapshot` (`session_queues_round_trip`, `forged_session_queues_are_refused`, `version_16_has_no_session_queues`, hostile properties) and the in-kernel `loaded_sessions_resume_without_prefill`, `turns_queued_at_capture_come_back_after_a_load`, `loaded_sessions_need_a_binding`, `another_model_prefills_a_loaded_session_again` (`ktest` and `ktest-smp`, both architectures)
  - [x] `rhizo load --bind-accel` (control protocol version 6, decided by the coordinator), `--accel-kv`, and the `control` test step; verify `cargo test -p rhizo-control` (`load_accel_bindings_have_one_encoding`, `version_6_requests_stay_in_version_6`), `cargo test -p rhizo-cli args`, the in-kernel `loaded_sessions_need_a_binding`, and the `control` test step on both architectures (`accel: 0 tokens prefilled again`)
- [x] 2.6 Benchmarks `accel.session_fork_us`, `accel.resume_prefill_tokens` (gated, a count), `accel.kv_restore_ms_per_gib` (D13; `accel.kv_shared_bytes` moved to 2.3, decided by the coordinator); verify `cargo xtask bench` and `cargo test -p xtask accel_kv_line_is_parsed`

## 3. Phase C: hosted APIs (no GPU)

- [x] 3.1 The broker as the `model` gateway: API keys on the host only, sessions on hosted models, a fake API server with a prefix cache and lifetimes (D8); verify `cargo test -p rhizo-cli api_gateway`
- [x] 3.2 Routing of fork families, breakpoints at fork points, lifetimes from the cell's state, cache keys derived per domain (D8, D9); verify `cargo test -p rhizo-accel routing` and the in-kernel `ten_forks_one_cache_write`
  - [x] The library half: fork families, their provider routes and cache key inputs, breakpoints at fork points, lifetimes from the expected idle time, in `rhizo-accel` (`routing.rs`); verify `cargo test -p rhizo-accel routing`
  - [x] The in-kernel `ten_forks_one_cache_write`, as D8 lays out (decided by the coordinator): (a) a turn of `max` 0 appends only, (b) one broker serving several engines, dispatching `Open` by fingerprint, (c) the fake API server hosted by `xtask` with its write and read counts; verify the in-kernel `ten_forks_one_cache_write` and `a_turn_of_max_0_appends_only` on both architectures
- [x] 3.3 Benchmark `accel.api_cache_writes` (D13), from an `accel hosted` cell forked into ten copies as the in-kernel `ten_forks_one_cache_write` runs it; verify `cargo xtask bench` (it reads 1)

## 4. Phase D: GPUs (self-hosted runner)

- [ ] 4.1 A self-hosted GPU runner in CI (nightly), with its scope written in `docs/` (D11); verify a green nightly job
- [ ] 4.2 Engines: llama.cpp on CUDA, Vulkan and Metal; vLLM with LMCache; SGLang with HiCache (D7); verify each adapter's fork and resume test on the runner
- [ ] 4.3 IOMMU check, binding of devices and partitions (MIG, AMD CPX and NPS, SR-IOV VFs) to one domain, the audited override (D5, D9); verify `cargo test -p rhizo-accel binding` and the runner's `two_domains_never_share_a_device`
- [ ] 4.4 Scrub between domains, with a LeftoverLocals-style probe (D9); verify the runner's `leftover_memory_reads_zero_across_domains`
- [ ] 4.5 `accel.time` shares with deficit round robin, device time charged back (D5); verify `cargo test -p rhizo-accel time_shares` and the runner's share test
- [ ] 4.6 `covert.accel_bps` between two MIG instances; the covert-channel inventory in `docs/security.md` (D9, D13); verify by reading and the runner's measurement

## 5. Phase E: compute sessions (GPU)

- [ ] 5.1 Driver-API remoting library and executor, `compute` right, read-only weight sharing (D1, D6); verify PyTorch inference in a cell on the runner
- [ ] 5.2 Suspend and lazy fork through driver checkpoints (D6); verify the runner's `compute_session_survives_fork_and_resume` and `accel.compute_fork_ms`

## 6. Phase F: vsock and confidential GPUs

- [ ] 6.1 virtio-vsock in `rhizo-virtio` and the link over it (D3); verify `cargo test -p rhizo-virtio vsock` and the in-kernel chat test over vsock where the host has `vhost-vsock`
- [ ] 6.2 Confidential driver VM, attested link (D9); verify on H100 hardware in CC mode

## 7. Documentation and CI

- [ ] 7.1 `docs/vision.md` (GPU section), `docs/security.md`, `docs/audit-scope.md` (the broker as a new boundary), `README.md` per the archive rule; verify by reading
- [ ] 7.2 Everything CI runs, for each phase; verify `cargo xtask ci` on both architectures and CI green
