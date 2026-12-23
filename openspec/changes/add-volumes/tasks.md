# Tasks

One small pull request per task, in order. Phase 1 is step 10.1 of the
wave, phase 2 step 10.2, phase 3 step 10.3, phase 4 step 10.4 and phase 5
step 10.5. Phase 3 waits for the coordinator's go, and 3.3 for
the snapshot format versions before its own. 2.3 uses `Thread::done` of
`complete-blocking-calls` and shares
`crates/rhizo-abi/src/{lib,signals}.rs` with `add-signals`: ask before
starting it. Hotspots: the snapshot format version in 3.3, the control
protocol version in 4.1, `bench/baseline.json` in 5.2, `docs/security.md`
in 5.3. `kernel/src/cell/{live,sched,host}.rs` are not touched.

## 0. Design

- [x] 0.1 Proposal, design, delta specs and tasks; verify `openspec validate add-volumes --strict`

## 1. Driver (library)

- [x] 1.1 virtio-blk over both transports: `submit`, `poll`, `lose`, `FLUSH` required, read-only refused, setup that gives up on a device that never resets (D3). Files: `crates/rhizo-virtio/src/blk.rs`, `src/blk/tests.rs`, `src/lib.rs` (the module and what setup shares). Verify `cargo test -p rhizo-virtio blk`: reads, writes and flushes on a simulated disk; every slot busy; error statuses; used entries, lengths and statuses of any value; a device that never answers a request, or never resets

## 2. The store (library)

- [x] 2.1 Format: volume table, volume headers, log records, their checked decoding and a fuzzer (D2, D11). Files: `crates/rhizo-fs/src/store/{mod,format}.rs`, `src/lib.rs` (the module line). Verify `cargo test -p rhizo-fs store::format`: round trips, every check of D11 refused, any bytes changed never panic nor pass the memory bound; a table of 32 volumes and a volume's header torn at each sector as they are written give the old one or the new one
- [x] 2.2 `Node::Stored`, the cache and commits: reads and writes that wait, file limit per volume, space, attach, a full log, a failed volume (D4, D5, D6). Files: `crates/rhizo-fs/src/store/{cache,commit,attach,tests}.rs`, `src/lib.rs`, `src/view.rs`, `src/codec.rs`. Verify `cargo test -p rhizo-fs store`: a property test that cuts power at every request, with any subset of unflushed writes kept, and finds the volume as at a commit no older than the last acknowledged, with cuts during a change of log, during the write of a volume header and of the table, and a second cut during recovery; a dropped last commit reported with its number, damage before the last commit refused; a flush that fails and drops blocks the disk still shows, then a new attach, commits and a power cut; a refused attach that writes nothing and gives its memory back; a model test against a tree in memory; overwriting in a full volume
- [x] 2.2b The last commit written again before the first new one after an attach (D4). Files: `crates/rhizo-fs/src/store/{again,attach,commit,tests}.rs`, `src/view.rs`. Verify `cargo test -p rhizo-fs store`: a flush that fails and drops blocks the disk still shows, a kernel that knows nothing of it, commits, a power cut, and every acknowledged commit there; a volume only read is never written; a last commit that changed fails the volume with nothing written
- [x] 2.3 The calls: `Wait::Volume` and `Wait::Commit`, `fsync`, `fdatasync`, `O_SYNC`, `O_DSYNC`, signals during a wait (D6); every request for a lock (`flock`, `fcntl` with `F_SETLK`, `F_SETLKW`, `F_GETLK` and the `F_OFD_` ones) fails, on every kind of file. No copy of a cell in such a call or with a volume before 3.3. Files: `crates/rhizo-cell/src/threads.rs`, `crates/rhizo-fs/src/{view,store/commit}.rs`, `crates/rhizo-abi/src/{files,lib,signals,volume_tests}.rs`, `src/signals/waits.rs`, `crates/rhizo-snapshot/src/lib.rs`, `kernel/src/cell/snapshot.rs`. Verify `cargo test -p rhizo-abi volume` (full counts across waits, an append not repeated, `EIO` of a failed volume), `cargo test -p rhizo-abi lock`, `cargo test -p rhizo-snapshot views` and the in-kernel `a_cell_in_a_call_on_a_volume_is_not_copied` on both architectures

## 3. Kernel, both architectures

- [x] 3.1 The disk and its poll, and the disk on every VMM (D3). Files: `kernel/src/disk.rs`, `kernel/src/main.rs`, `kernel/src/cell/transfer.rs`, `kernel/src/arch/*/platform.rs`, `kernel/src/tests/disk.rs`, `xtask/src/vmm.rs`. Verify the in-kernel `disk_reads_what_it_wrote` on QEMU on both architectures, on Firecracker and Cloud Hypervisor in CI, and `cargo xtask bench --icount-only` with no gated count worse
- [x] 3.2 The store and attached volumes: made, attached a step per answer of the disk, detached unchanged; memory set aside within the bound on all volumes; a refused or abandoned attach undone; `FILES_MAX` lowered until each single call stays near 10 ms, with the figures in D2 (D2, D5); an idle CPU polls the disk whatever the cells wait for (D3). Files: `kernel/src/cell/{volumes,transfer,views,handles,host}.rs`, `kernel/src/{disk,memory}.rs`, `crates/rhizo-fs/src/`, `kernel/src/tests/volumes.rs`. Verify `cargo test -p rhizo-fs store`, the in-kernel `volume_` tests and `disk_reads_what_it_wrote` on both architectures, in `ktest` and `ktest-smp`, and `cargo xtask bench --icount-only` with `cell.syscall`, `cell.switch` and `cell.crowded_end` as before
- [ ] 3.2b Volumes granted as live views, once 2.3 is in: grant, revoke, last grant (final commit, then detach), exposure (D7); what is set aside follows the cache as cells read (`Aside::used`), so that nothing counts twice; after the disk is lost, calls on an attached volume fail with `EIO` and it still detaches; no cell can bring about a long step (D2) again and again; a cell with a volume is not suspended before 3.3, tested with a volume in place of `Host::set_done`, which goes; `Abi::disk_answered` after the answers of the disk and after a revoke. Files: `kernel/src/cell/volumes.rs`, `kernel/src/cell/views.rs`, `kernel/src/cell/services.rs`, `crates/rhizo-cap/src/grants.rs` (copies' rights), `kernel/src/tests/volumes.rs`, `cells/src/bin/volume.rs`. Verify the in-kernel `volume_outlives_its_cell`, `volume_larger_than_the_quota`, `volume_revoked`, `volume_refused_changes_nothing` and `volume_copies_only_read` on both architectures, in `ktest` and `ktest-smp`
- [ ] 3.3 The next snapshot format version (hotspot; the coordinator gives its number when the code starts): the volume record, open descriptions and waits (code 4 for `Wait::Commit`, `Wait::Volume` as ready; `Thread::done` of every thread that has it, whatever it waits for, as task 2.1 of `complete-blocking-calls` needs; no kernel writes a file that loses either in silence, D6), the step from the version before, a recorded file of it; suspend, resume, fork, template, bundle (D8). Files: `crates/rhizo-snapshot/src/`, `crates/rhizo-fs/src/codec.rs`, `kernel/src/cell/{held,snapshot,views}.rs`. Verify `cargo test -p rhizo-snapshot volume`, the upgrade test of a recorded file, and the in-kernel `volume_across_suspend` (a file open, one removed while open, a thread in `fsync`) on both architectures
- [ ] 3.4 Hostile tests (D11): colluders over two volumes, `fsync` storms, file and block limits, a forged store, a stalled disk. Files: `kernel/src/tests/{volumes,collusion}.rs`. Verify each on both architectures

## 4. Host

- [ ] 4.1 Control protocol version 8 (hotspot): the requests of D9 and their checked decoding. Files: `crates/rhizo-control/src/`. Verify `cargo test -p rhizo-control volume` (round trips, `Error::Version` for version 7)
- [ ] 4.2 The control kernel's side: requests, attach while cells run, grants at `run` and `load`, a commit before `save` and at shutdown, scoped clients refused, audit records. Files: `kernel/src/control/volumes.rs`, `kernel/src/control.rs`, `kernel/src/audit.rs`. Verify `cargo xtask check` and, with 4.3, the `control` step
- [ ] 4.3 `rhizo up --store`, `rhizo volume`, `run --volume`, `grant volume`, `load --bind-volume`. Files: `cli/src/{volume,args,main,serve}.rs`, `xtask/src/control.rs`. Verify `cargo test -p rhizo-cli volume` and the `control` step on both architectures: a volume written, the VMM killed after an `fsync`, `up` again, the data read; a cell saved and loaded with its volume bound

## 5. Benchmarks and documents

- [ ] 5.1 The metrics of D10 in the `bench-cell` kernel. Files: `kernel/src/cell/bench/`, `xtask/src/bench.rs`, `bench/README.md`. Verify `cargo xtask bench` reports them on both architectures
- [ ] 5.2 Their baselines (hotspot `bench/baseline.json`), after asking the coordinator; verify `cargo xtask bench --check` against a run of main
- [ ] 5.3 `docs/security.md` (hotspot), after asking the coordinator: the store as a hostile input, the limit of D4 (a host that drops blocks and reports no error), the disk among shared resources and timing channels, what stays in the host's file; `docs/overview.md`, with what a sparse file counts against `df` and `du`; the code map in `AGENTS.md` with each task that adds a file; verify the docs job's checks
