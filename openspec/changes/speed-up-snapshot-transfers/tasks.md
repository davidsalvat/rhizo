# Tasks

## 1. What limits a transfer

- [ ] 1.1 The counters and cost parts of D1 (host-side metrics of Firecracker, `ss -tin` samples, the loop's counters with `profile`), host-only where possible
- [ ] 1.2 One dispatch on the `compare` runner class; D2 filled with the figures and the limit they show

## 2. Choice

- [ ] 2.1 One option of D3 chosen with D2's figures; its requirements in the delta specs; a protocol version reserved if it needs one
- [ ] 2.2 The tasks of the chosen option, the transfer as a step of the run loop first

## 3. What is still one hold (design D5)

- [ ] 3.1 The export at the start of a save in parts too, or a bound on it. Verify: `file_save_until_connect_us` at 128 MiB under 5 ms
- [ ] 3.2 `load` and `load_tree` at the end of a load in parts too, or a bound on it. Verify: `file_load_until_reply_us` at 128 MiB under 5 ms
