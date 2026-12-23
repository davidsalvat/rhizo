# Tasks

## 0. Design

- [x] 0.1 Proposal, design and delta specs; verify `openspec validate end-watches --strict`
- [x] 0.2 The coordinator's decisions on D1 to D4 and the protocol version (D5) recorded in the design

## 1. Libraries

- [x] 1.1 `rhizo-control`: `Request::Unwatch` at the new version, refused by `encode_as` of the version before; verify `cargo test -p rhizo-control`

## 2. Kernel

- [x] 2.1 `unwatch` by identifier and cells, unscoped (a scoped one refused), and the bounds of 8 scoped and 16 unscoped watchers on `output` (D1, D4); verify the `control` step's new scenarios on both architectures, among them "Two closed watches", "A live watcher saw it" and "A scoped client cannot lock the operator out"

## 3. Relay

- [x] 3.1 `unwatch` on a client's close or failed write, output held for the next watch of the cell, a client's `unwatch` refused (D2, D3), as a type tested on the host (rules 1 to 3 of D3: two gone routes, a holder whose `unwatch` is done first, a live watcher, a refused `output`, the room); verify `cargo test -p rhizo-cli` and `diff_saves` in the `control` step with no sleep
