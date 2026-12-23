# Tasks

## 0. Design

- [ ] 0.1 Proposal, design and delta specs; verify `openspec validate end-watches --strict`
- [ ] 0.2 The coordinator's decisions on D1 to D4 and the protocol version (D5) recorded in the design

## 1. Libraries

- [ ] 1.1 `rhizo-control`: `Request::Unwatch` at the new version, refused by `encode_as` of the version before; verify `cargo test -p rhizo-control`

## 2. Kernel

- [ ] 2.1 `unwatch` (scoped: the subtree only) and the bound of 16 watchers on `output` (D1, D4); verify the `control` step's new scenarios on both architectures

## 3. Relay

- [ ] 3.1 `unwatch` on a client's close or failed write, output held for the next watch of the cell, a client's `unwatch` refused (D2, D3), as a type tested on the host; verify `cargo test -p rhizo-cli` and `diff_saves` in the `control` step with no sleep
