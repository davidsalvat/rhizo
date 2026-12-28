# Tasks

## 1. What limits a transfer

- [ ] 1.1 The counters and cost parts of D1 (host-side metrics of Firecracker, `ss -tin` samples, the loop's counters with `profile`), host-only where possible
- [ ] 1.2 One dispatch on the `compare` runner class; D2 filled with the figures and the limit they show

## 2. Choice

- [ ] 2.1 One option of D3 chosen with D2's figures; its requirements in the delta specs; a protocol version reserved if it needs one
- [ ] 2.2 The tasks of the chosen option, the transfer as a step of the run loop first

## 3. What is still one hold (design D5)

- [ ] 3.1 The export at the start of a save in parts too, or a bound on it. Verify: `file_save_until_connect_us` at 128 MiB under 5 ms
- [ ] 3.2 A load's file read in parts (design D6)
  - [x] 3.2a The reader in `rhizo-snapshot`: pieces, one decoder, bundles. Verify with host tests, the first seen failing before: a file and a bundle cut at any place read the same as whole, and forged ones are refused the same; no step copies more than 256 KiB; let go after any step, every frame comes back
  - [x] 3.2b The kernel's loads use it. Verify with in-kernel tests of each scenario of the five requirements on loads (from "Loads read in parts" to "Limit of a loaded cell"), and the `control` step
  - [ ] 3.2c The step that checks, and the end of a template's and a subtree's load, measured with the CPython cell under KVM; what passes 5 ms is cut. Verify: `file_load_until_reply_us` at 128 MiB, and the longest wait of a cell on the same CPU (`file_save_load_cell_wait_us`), under 5 ms
