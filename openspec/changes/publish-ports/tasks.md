# Tasks

Order: 1, 2 and 3 are a pull request each, and 3.2 is known before 2 merges.
1.1 takes control protocol version 15 (reserved). 2.x starts after `reconnect-
the-server` (#686) is merged: both change `serve.rs`.

## 1. Protocol and kernel

- [x] 1.1 Protocol version 15 (D4): the frames and their checked decoding. Verify with host tests: round trips, hostile bytes, 16 KiB plus one refused, version 14 read and written as before
- [x] 1.2 `rhizo-net`: reset a connection from the kernel's end. Verify with a host test: the cell's end reads `ECONNRESET`, with and without unread bytes. (CI run 51878679131 of #706)
- [x] 1.3 `kernel/src/cell/inbound.rs` and `kernel/src/control/publish.rs` (D1, D5, D7, D8): `connect`, `bytes` both ways, windows, the cell's meter and mark, resets when the host's connection changes. Verify with in-kernel tests on both architectures: echo; suspend and resume with bytes on the way; fork; kill; a cell with no room; the 65th connection; a client that reads nothing; a parked cell woken; a late frame of a closed connection; a second `connect` under a number in use
- [x] 1.4 Room by cell (D6). Verify in the `control` step: one cell with 64 connections that send without pause beside a watched cell that prints one line: `list` is answered and the line arrives, within the bounds the step has for #670. (CI run 51942506908 at c753149: QEMU on both architectures, Firecracker, Cloud Hypervisor)
- [x] 1.5 `cell.loopback_rtt_insns` and `cell.syscall_insns` unchanged on both architectures. Verify with CI's counts before and after, in the pull request. (#729 at 4730926: 7259 and 320 on x86_64, 6740 and 269 on AArch64, as before it)
- [x] 1.6 Moving bytes, both ways together, takes at most a sixth of the boot CPU while cells want it (D6). Verify with a host test of the rule for slices of any length, and in-kernel tests on both architectures: a cell that sends without end beside one that computes; bytes that wait only while a cell is ready; frames that arrive without end; a request before bytes that wait. Before and after on KVM in the pull request
- [x] 1.7 At most 256 KiB of connections' bytes in the queue to the host (D6). Verify with a host test of the count, and the share of 1.4 in the `control` step on every VMM. (The same run)

## 2. The host

- [x] 2.1 `Watches`: identifiers skip those in use; `connect` and `bytes` of clients refused, scoped or not. Verify with host tests, one that wraps the counter over an open connection
- [x] 2.2 `cli/src/publish.rs` (D2, D3, D5): listen, windows, limits, resets. Verify with host tests against a fake kernel: a busy port starts no cell; a client that goes before naming a cell; a client that reads nothing holds 256 KiB and stops no other; a link lost inside a frame resets
- [x] 2.3 `--publish` and `--publish-beyond-this-host` on `run` and `load`, `ps`, the help, the message under WSL and the audit records (D2, D3, D8). Verify with host tests of the arguments, the refusals and the message for a given kernel release, and the `control` step: a page fetched through the port on QEMU and Firecracker, and the refusal without vsock. (The same run; the refusal, on a host without `/dev/vhost-vsock`)
- [x] 2.4 A listener's full queue (D3): the code `full`, the server's tries. Verify with host tests against a fake kernel, an in-kernel test on both architectures, and the `control` step with 20 clients at once on a listener of 5. (The same run)

## 3. Figures and documents

- [x] 3.1 The metrics of D9, reported and not gated until there are ten runs. Verify with a `bench` run. (Run 51955011013: Firecracker and Cloud Hypervisor on five machines)
- [x] 3.2 What an upload takes from another cell on one CPU (D6), in the pull request; the reader takes slices if it is more than an equal part (it was: probe runs 51943248893 and 51948858084)
- [x] 3.3 README, and the text for `docs/security.md` in the pull request: the port as a way out of the cell, the browser, what is left. (The command of the README ran as it stands in run 51956472585)
- [x] 3.4 Charge the time of a pass to the cells whose bytes it moves (D6), after `show-cell-usage` settles what the kernel's time counts for. Verify with an in-kernel test: a cell with a CPU limit that sends without end gets less, one beside it that computes does not
