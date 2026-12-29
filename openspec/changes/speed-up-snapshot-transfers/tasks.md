# Tasks

## 1. What limits a transfer

- [ ] 1.1 The counters and cost parts of D1 (host-side metrics of Firecracker, `ss -tin` samples, the loop's counters with `profile`), host-only where possible
- [ ] 1.2 One dispatch on the `compare` runner class; D2 filled with the figures and the limit they show

## 2. Choice

- [ ] 2.1 One option of D3 chosen with D2's figures; its requirements in the delta specs; a protocol version reserved if it needs one
- [ ] 2.2 The tasks of the chosen option, the transfer as a step of the run loop first

## 3. What is still one hold (design D5)

- [ ] 3.1 A save sends the cell's own pages, in steps (design D7). The check was `file_save_until_connect_us` at 128 MiB under 5 ms; that time now holds a whole pass over the pages, for the checksum that is recorded before any byte leaves. It runs in steps, so what is checked is the longest one
  - [x] 3.1a The file read out of its snapshot, in `rhizo-snapshot`. Verify with host tests: in steps of any size the bytes are those of the file made whole, tracked saves and diffs too; a byte changed after the checksum was taken keeps the last four from leaving
  - [x] 3.1b The kernel's saves of a cell or a template use it. Verify with in-kernel tests of each way to write a page between the two passes, of each way out (nothing stays set aside), of a resume refused and of a change of domain; the `control` step; `cell.resume_insns` and the kill counts level. Under KVM: the longest step of a save of the CPython cell under 5 ms; in paired rounds with main, first saves included, `file_save_until_connect_us` no worse, and the whole save and `file_save_busy_us` beside it, with the price of the second reading (D7) in the pull request. The longest wait of a cell is 3.1e
  - [ ] 3.1c The save of a subtree
  - [ ] 3.1d The save with views
  - [ ] 3.1e No wait of another cell passes 5 ms during a save: `file_save_cell_wait_us` at 128 MiB, first saves included. After 3.1b, 11 of 108 saves under KVM on three machines passed it, the worst at 8.31 ms. One poll of the network card can take up to 3 ms, and a pass has several, with one more by the run loop before the cell runs; the host took 0.12 ms of those waits at most. Verify: every round under 5 ms. Then the bound goes into the specs
    - [x] A pass reads the clock after each step, not before it, so none starts once its time is over. Verify with a host test with a clock of its own, seen failing before. Under KVM it was 1 of 108 saves past 5 ms (5.08 ms) in the run of its pull request, and 1 of 48 (7.6 ms) in a later one on six machines, where saves and loads also took 5 to 17 % longer than before it
    - [x] Shorter polls of the card: it is told once for up to 16 buffers (design D8). Verify with host tests with a device of their own: every way a poll ends, and any sequence of sends leaves none it was not told of; the exits counted, and saves, loads, waits and round trips timed under KVM in paired rounds
- [ ] 3.2 A load's file read in parts (design D6)
  - [x] 3.2a The reader in `rhizo-snapshot`: pieces, one decoder, bundles. Verify with host tests, the first seen failing before: a file and a bundle cut at any place read the same as whole, and forged ones are refused the same; no step copies more than 256 KiB; let go after any step, every frame comes back
  - [x] 3.2b The kernel's loads use it. Verify with in-kernel tests of each scenario of the five requirements on loads (from "Loads read in parts" to "Limit of a loaded cell"), and the `control` step; under KVM `file_load_cell_wait_us` at 128 MiB under 5 ms in the median, and the worst rounds with their cause
  - [ ] 3.2c The step that checks, and the end of a template's and a subtree's load, measured with the CPython cell under KVM; what passes 5 ms is cut. Verify: `file_load_until_reply_us` at 128 MiB, and the longest wait of a cell on the same CPU (`file_load_cell_wait_us`), under 5 ms
