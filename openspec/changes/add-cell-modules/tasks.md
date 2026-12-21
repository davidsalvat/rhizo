# Tasks

Nothing below starts before phases 1, 2 and 4 of `add-cell-hierarchy`
(and phase 3 for file-only modules) are in. The user decided the open
questions (proposal, "Decisions taken by the user").

## 0. Design

- [x] 0.1 Proposal, design and delta specs, and the modules section of `docs/cell-hierarchy.md`; verify with `openspec validate add-cell-modules --strict`
- [x] 0.2 The user's decisions recorded (operator approval for roots, Rhizo's own package proxy, static chat as default) with key management (D2, D4a, D5a, D6); verify with `openspec validate add-cell-modules --strict`

- [x] 0.3 The default for module children (empty policy, no `spawn`, ask the agent) and opt-in delegation recorded (D3a); verify with `openspec validate add-cell-modules --strict`
- [x] 0.4 The state-of-the-art review applied to modules: module templates as public objects, module children reseeding, the build token dead before the freeze, accelerator handles only by derivation (D1, D5, D5a, D7; H-D21, H-D22, H-D24); verify with `openspec validate add-cell-modules --strict`

## 1. Modules and requests

- [x] 1.1 Module policy (budget, entries, approver) in `rhizo-cap`, with subset and intersection (D3); verify `cargo test -p rhizo-cap module_policy` (property: a child's policy never exceeds its parent's)
- [x] 1.2 Kernel module table; the `add` request on the kernel endpoint with the `modules` right; whitelist, catalogue, budget and egress checks; spawn and channel (D1, D2); verify the in-kernel `modules_are_child_cells` on both architectures
  - Done in two steps: the tree's module policy and module children (#210), then the module table and `add` (this step). The host registers modules with `Host::load_module` until the control request of phase 2 (`rhizo module load`). An add that needs approval is refused with `EACCES` until 1.3, and module children get no kernel endpoint until 1.3a.
- [x] 1.3 Approvals: the parent's `approvals` channel, host events, deadline, one pending request per cell, the operator always for roots, audit records (D2); verify the in-kernel `module_approvals` and `root_adds_need_the_operator` on both architectures, `cargo test -p rhizo-control` and `-p rhizo-cli` (version 5 frames, `rhizo approvals`, `approve`, `deny`), and the `control` test step (`rhizo approvals` with nothing waiting, `approve` and `deny` of no request)
  - In two steps: approvals in the kernel (parent channel, operator list, deadline, one per cell, refusal on suspend), verified by `module_approvals` and `root_adds_need_the_operator` on both architectures; then the control frames (protocol version 5, with `reparent --cpus` of D17 of `add-cell-hierarchy`), audit records and `rhizo approvals`, `approve`, `deny`.
  - The `control` step's approval of a module waiting for the operator moved to 2.2: modules first load through the host there (`rhizo module load`), so before it no add can wait for the operator in a VM `rhizo` drives.
- [x] 1.3a Module children: empty policy and no `spawn` by default; the `delegate` section of `add` with its entry, budget, egress, approver and depth checks, audit records and `rhizo ps --tree` (D3a); verify `cargo test -p rhizo-cap delegation` (property: a delegated policy never exceeds its delegator's), the in-kernel `module_child_asks_its_agent` and `delegated_grandchildren`, and the `control` test step (`ps --tree`)
  - In two steps: module children's defaults (a kernel endpoint with the `modules` right only, the empty policy, refusals audited) and a sibling reached through a channel, verified by `module_child_asks_its_agent` on both architectures; then the `delegate` section, `delegated_grandchildren`, `cargo test -p rhizo-cap delegation` and `ps --tree`. The second step is itself in two: the `delegate` section, its checks and audit record, verified by `cargo test -p rhizo-cap delegation`, `cargo test -p rhizo-control add_delegate` and `delegated_grandchildren` on both architectures; then `ps --tree` and the `control` step.
  - `ps --tree` is verified by `cargo test -p rhizo-cli ps_tree` (a delegated policy on its module's row) and `cargo test -p rhizo-control list_modules` (the list's addition to version 5), and the `control` step runs `ps --tree` as before. Its check of a delegated module in a VM moved to 2.2: modules first load through the host there (`rhizo module load`), so before it no module can be added, nor a policy delegated, in a VM `rhizo` drives.
- [x] 1.4 `exec` and `repl:python` interfaces, `rhizo_module.py` and `rhizo-mod` (D1); verify the in-kernel `numpy_as_a_capability` with CPython built
  - In two steps: the `repl:python` interface and `rhizo_module.py` (client and server), verified by `numpy_as_a_capability` (in the packages kernel, with CPython built: natively, so on the architecture of the host that builds it); then `rhizo-mod` (the static client command, and the `exec` server loop a command is linked with, design D1), verified by the in-kernel `exec_module` (an agent adds an `exec` module with `rhizo-mod` and runs it, a malformed request included) on both architectures.
- [x] 1.4a Module servers reseed after the copy, and loaded modules are published (D1, H-D21, H-D22); verify the in-kernel `module_children_reseed` (two agents in two domains add `python`; their `random.random()` answers differ) with CPython built
- [x] 1.5 File-only modules as snapshot views (D1); verify the in-kernel `file_only_module`
- [x] 1.6 Snapshot format version 14: module policy, with its upgrade step from 13 and a recorded version-13 file (D7, H-D20); verify `cargo test -p rhizo-snapshot module_policy` and `version_13_file_upgrades`
- [x] 1.7 Hostile tests: `requests_grants_no_internet`, `module_refusals`, `child_policy_is_a_subset`, `module_requests_fuzzed` (hostile frames on the endpoint); verify on both architectures
  - `child_policy_is_a_subset` covers every way a cell gets a module policy: the host's placement, `set_modules` and moves, an agent's delegation and a delegated module's own. `module_requests_fuzzed` sends 3000 frames from a fixed-seed generator; those carrying the kernel endpoint itself are refused at `sendmsg` (`EPERM`, a kernel endpoint moves to no one), every other gets one reply with its identifier, empty frames included.

## 2. Signed catalogue

- [x] 2.1 Module file format (snapshot, canonical manifest), minisign verification, trusted keys and revocation list in `cli` (D4); justify `ed25519-dalek` (BSD-3-Clause) and `blake2` (MIT or Apache-2.0) in `deny.toml`; verify `cargo test -p rhizo-cli module_files` (changed byte, unknown key, revoked digest)
  - In `cli/src/module.rs`: the file's layout, the canonical manifest (requiring `name`, `version` and `arch`, and a digest in a `base` table; `rhizo module load` reads the other keys in 2.2), minisign's public keys and prehashed signatures (also checked against a file signed by the `minisign` tool), the trusted comment (`name@version`, `base:<digest>`), the trust directory's keys and the revocation list's `[key.<id>]` and `[digest.<digest>]` tables. The list's signature and sequence number, the keys' sidecars (purpose, validity) and the permission checks are 2.1a's.
- [x] 2.1a Key management: `rhizo keys generate`, `rotate` (grace period), `revoke` (signed list, sequence number), trust directory with purpose and validity, permission checks, signing command (D4a); verify `cargo test -p rhizo-cli keys` (rotation, rollback refused, writable trust directory refused, signature outside validity refused)
  - In `cli/src/keys.rs` (generation, minisign's encrypted secret key files, the signing command, rotation, revocation) and `cli/src/module.rs` (sidecars, signing times, the signed list and its sequence number, permission checks); the formats are in design D4a, "Task 2.1a". Also checked by hand: the `minisign` tool signs with a secret key `rhizo keys generate` made, and verifies the revocation list `rhizo keys revoke` signed.
- [x] 2.2 `rhizo module load`, `list`, `check`, `unload [--kill]`, `resign`, `--unsigned`; verify the `control` test step, which also runs an agent whose add of a loaded module waits for the operator, `rhizo approvals` listing it, `rhizo approve` making it and `rhizo deny` refusing a second (moved from 1.3), and an add delegating a policy that `rhizo ps --tree` shows on the module (moved from 1.3a)
  - Control protocol version 6 gains `load module`, `modules` and `unload module`, and an optional module policy at the end of `run` (decided by the coordinator, design D4, "How the host speaks to the module table"); verified by `cargo test -p rhizo-control` (`module_requests_stay_in_version_6`, the round trips), `cargo test -p rhizo-cli` (`policy_files_are_read`, `module_loads_are_admitted`, `module_check_names_revoked_and_expiring_modules`, `module_commands_parse`) and the `control` step on both architectures. File-only modules wait for a later task.
- [x] 2.3 Delta files: base page records, base digest check, shared frames (D4); verify `cargo test -p rhizo-snapshot base_pages` and the in-kernel `delta_module_shares_its_base`
  - Snapshot format version 16 (decided by the coordinator: version 14 shipped the module policy alone, 15 is model sessions), with its upgrade step from 15 and a recorded version-15 file (`version_15_file_upgrades`); the layout is in design D4, "How version 16 holds them". The kernel's module table keeps each module's digest (`Host::load_module`), and `Host::read_snapshot` decodes a delta against the loaded module its base digest names; the control kernel's `load` goes through it, so a delta loads once its base is loaded as a module (`rhizo module load`, 2.2). `module.file_bytes` is task 5.1's.

## 3. Builder

- [x] 3.0 `rhizo proxy`: lockfile allowlist, upstream over verified TLS, hash check before serving, per-build tokens, limits, listening only where the guest reaches the host, JSON-lines log and build summary in the audit log, `--offline` from the cache; justify `ureq`, `rustls` and `sha2` in `deny.toml` (D5a); verify `cargo test -p rhizo-cli proxy` against a fake upstream (off-list project and version, wrong hash, foreign redirect, missing token, token after the install ended, oversized file)
  - In `cli/src/proxy.rs`, with the build summary as a host record of the audit log (`cli/src/audit.rs`, verified by `cargo test -p rhizo-cli host_records`); what was decided while building it is in design D5a, "Task 3.0, as built". The fake upstream speaks TLS with a test CA (`cli/testdata/proxy/`). `cargo deny check` passes.
- [x] 3.1 Builder template, `index` egress rule set (the proxy, carved out of the floor for builders only), lockfile install with hashes, tree digest, freeze (D5); verify the `control` step `builder_is_confined`, `builder_refuses_a_bad_hash` and `agents_cannot_reach_the_proxy`
  - In two steps: control protocol version 6 gains the `builder` flag at the end of `run` and the floor's `index` rules (design D5, "How the host marks a builder"), verified by `cargo test -p rhizo-control builder_fields_stay_in_version_6` (a control kernel refuses both until the second step); then the builder itself.
  - The builder is `rhizo run python --builder` with `cells/python/rhizo_build.py`, a wheel-only install that requires hashes (design D5, "Task 3.1, as built"); the proxy comes from `rhizo up --index`. Verified by the `control` step on both architectures against `rhizo proxy --offline` (the CPython part on x86_64 locally) and `cargo test -p rhizo-net index_rules_reach_builders_only`.
- [ ] 3.2 `rhizo module build --twice` (with what 3.1 left to it: source distributions the lockfile allows, `SOURCE_DATE_EPOCH`, `PYTHONHASHSEED=0` and `compileall --invalidation-mode unchecked-hash`), `review`, `approve` (signing through minisign), `request`; verify the `control` test step (lockfile to signed catalogue file, digests equal)
- [ ] 3.3 Private `pip install` in an agent; verify the in-kernel `pip_inside_an_agent_stays_private`

## 4. Static chat agent

- [ ] 4.1 `cells/c/chat.c`, with `python` added at the first snippet; the default of `rhizo chat`, `--agent python` for CPython (D6); verify the `control` test step against the recorded transcript on both architectures

## 5. Benchmarks, documentation, CI

- [ ] 5.1 `module.add_us`, `module.extra_bytes`, `module.file_bytes`, `chat.static_bytes`, `chat.static_turn_us` (D8); verify `cargo xtask bench --env ci --check` with no gated regression
- [ ] 5.2 `docs/security.md`: modules, signing, builder; verify by reading
- [ ] 5.3 Everything CI runs; verify `cargo xtask ci` on both architectures and CI green
