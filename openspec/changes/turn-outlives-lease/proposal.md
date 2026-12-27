# Proposal

## Why

Two in-kernel tests failed in one CI run (52126514227), neither for the change
it tested:

- **`a_turn_waits_for_the_cards_address`**: a kernel fault. When the card loses
  its lease, the connections made with it are reset. The link to the
  accelerator broker waits for the next lease only if it is looked at while the
  card has no address. On a loaded machine the next lease can come first: the
  link then found a reset connection and failed the turn with `EIO`, with
  nothing of it sent.
- **`an_end_for_want_of_memory_says_who_refused`**: a fault of the test. A cell
  and its copy compete for the last memory. The test took for granted that the
  copy is the one refused, but the source wakes every millisecond, and after a
  fork its first write needs a page too. Refused, it ended and gave its memory
  back, and the copy wrote all it had to. In 64,000 rounds on 16 machines this
  came 12 times, on AMD and Intel. The two never had a page in common that
  either could write.

## What Changes

- The link opens another connection when the card's address changed since it
  opened this one, if the broker has not proved itself on it yet: until then no
  request goes out.
- In the memory test the source is frozen: it keeps its memory and never runs.

## Impact

- Specs: `accelerators`.
- Code: `crates/rhizo-net/src/wire.rs`, `kernel/src/cell/accel.rs`.
- No path that a cell's calls take changes: one comparison at each look at a
  link whose broker has not proved itself.
