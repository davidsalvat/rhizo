# Tasks

Waits for protocol 14.

- [ ] 1.1 `rhizo-control`: rights in each binding of a load, protocol 13's
  form read as `observe` and never written; verify `cargo test -p
  rhizo-control`
- [ ] 1.2 The kernel grants the intersection, refuses an empty one at the load
  and audits both (D1, D2); verify the in-kernel test of loaded handles, with
  a file changed to record every right under `server`: bound with `message` it
  holds `message` only, bound without rights `observe` only
- [ ] 1.3 `--bind <label>=<id>[:<rights>]`, the line for each binding, and the
  refusal on protocol 13 (D2, D3); verify `cargo test -p rhizo-cli` and `cargo
  xtask test --only control`, with the uses of D4 changed
- [ ] 1.4 `docs/cell-hierarchy.md`; verify the links check
