# Tasks

Tasks 1 and 2 start after the bug fixes of the review they come from.

## 1. Tree

- [ ] 1.1 `rhizo-cap`: a promoted cell keeps the least time left (D2); verify `cargo test -p rhizo-cap promotion_keeps_the_deadline`
- [ ] 1.2 `rhizo-cap`: a request out of a capped subtree or a domain with a set is refused, the place and cap of cells at a parent's end (D3, D4); verify `cargo test -p rhizo-cap promotion_keeps_the_cap`, a property test: over random trees and ends, the caps of what is left of a capped subtree never add up to more than its cap
- [ ] 1.3 `rhizo-cap`: the weight split (D5); verify `cargo test -p rhizo-cap promotion_splits_the_weight`, a property test: the roots' weights never add up to more after a promotion, and once every promoted cell ended while its lender lives, each root has the weight it began with

## 2. Kernel

- [ ] 2.1 `settle` and `reparent` apply 1.1 to 1.3, waiting adds are refused (D6), and the audit names the limits (D7); in-kernel tests in `kernel/src/tests/budgets.rs` and `shares.rs`; verify `cargo xtask test --only ktest` on both architectures
- [ ] 2.2 The host shares by weight after a promotion and is back to round robin once the promoted cell ended (D5); in-kernel test; same command
- [ ] 2.3 The other ways to become a root (D8): in-kernel tests of a suspended child and a template whose capped ancestor ends, then resumed and copied; of a cell copying a template it controls; and of a saved cell loaded back and a host's fork of a capped child, showing that these two are the operator's; same command
- [ ] 2.4 `cargo xtask bench --icount-only` on both architectures: no gated count beyond its threshold
