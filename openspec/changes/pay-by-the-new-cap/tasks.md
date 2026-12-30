# Tasks

- [x] 1.1 The new budget with the debt (D1). Verify: a host test over a cap
  before that is higher and lower than the new one, a cell stopped and not, with
  a part and without, and the shares two periods later; it fails without the new
  budget, without a part, and without the note of a stop that ends sooner.
- [x] 1.2 An in-kernel test: two children kept at a capped cell's end wait for as
  many periods to begin as their parts need, at once and by parts. Verify: it
  fails without the debt, and by parts without 1.1.
- [x] 1.3 `cell.crowded_move_insns`, `cell.crowded_end_insns`,
  `cell.crowded_kill_insns` and `cell.switch_insns` level with main.
