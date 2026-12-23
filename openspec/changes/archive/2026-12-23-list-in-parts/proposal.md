# Lists that no number of cells can close

## Why

`list`, `grants` and `approvals` answer in one frame, and a frame holds
1 MiB. A reply that would be longer is refused (`the reply does not fit a
frame`), so the operator sees nothing at all. The cells decide how long
the reply is:

- **`list`** (`rhizo ps`) takes from 49 bytes a cell to 10,898, when its
  label, egress rules and delegated module policy are the longest allowed.
  About 19,800 plain cells fill the frame, and 96 of the largest.
- **`grants`** without a cell takes up to 92 bytes a grant: 11,397 fill
  it, which 45 cells at the handle limit hold.
- **`approvals`** takes up to 857 bytes for each cell waiting: 1,223
  cells.

An agent reaches the first by itself. With a module policy whose budget
allows 161 modules at once and one entry for `python`, that many can run,
each with a 64-byte label and a delegated policy of 64 entries: at most
128 added by the agent (its bound on channels), the others by its modules.
The operator's `ps` then shows no cell of any domain until they end. The host
chooses that budget, but nothing tells it that a large one costs it `ps`.

The kernel's table of cells holds 65,536, more than one `list` can carry
even when every cell is plain, and a higher bound is being designed.

## What Changes

- **Parts (design D1).** `list`, `grants` and `approvals` can be asked for
  the rows after a given one. A part has a bounded size and says how far
  the listing goes.
- **What a listing shows (D2).** Each cell at most once, and every cell
  that lives through the whole listing.
- **`ps --tree` over parts (D3).** Every cell received is printed once,
  even if the tree changed between two parts.
- **Bounded work and memory (D4).** A part takes one pass over the table
  of cells and a fixed amount of memory. Today a list takes a pass for each
  of its rows.

## Impact

- Specs: `control-plane` ("Control protocol", "Tree under control").
- Code: `crates/rhizo-control`, `kernel/src/control.rs`,
  `kernel/src/control/{tree,grants}.rs`, `cli`.
- Protocol: a new version, whose number is given when the code starts.
  With a kernel of the version before, the host asks as today.
- Not here: `module request`. Its reply already empties what it takes, so
  it needs no new request, and its fix goes on its own (D5).
