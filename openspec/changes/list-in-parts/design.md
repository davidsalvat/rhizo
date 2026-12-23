# Design: lists in parts

## Context

- A frame's payload is at most 1 MiB (`MAX_PAYLOAD`). A reply past it goes
  out as a refusal.
- The host numbers cells from a counter that only rises in a boot. The
  kernel's table keeps them in that order, and a number is never used
  again. Grants and approvals are numbered from counters of their own.
- A scoped client gets `list` of its subtree through the same reply.

Sizes, from the encoding (the reply itself takes 13 bytes):

| Reply | Smallest row | Largest row | Rows of the largest in 1 MiB |
|---|---|---|---|
| `list` | 20 (ended), 53 (running) | 10,898 | 96 |
| `grants` | 24 | 92 | 11,397 |
| `approvals` | 21 | 857 | 1,223 |
| `modules` | 81 | 209, and 4 for each child | see D5 |

## D1. The request and the reply

- `after { from, request }` wraps one of `list`, `grants` and `approvals`,
  as `scoped` wraps a request: only rows numbered above `from` are wanted,
  in rising order. The kernel refuses it around any other request, and
  `scoped` may hold it (never the reverse).
- The reply is the body of the request it wraps, in a `part { end, body }`.
  The kernel fills it up to 64 KiB of rows and stops before the row that
  would pass that. The largest row is far below 64 KiB, which a
  compile-time check keeps true, so a part with rows left always holds one.
- `end` is the highest number there is when the part is made, or 0 when
  this part reaches it.
- The host asks from 0, then from the last row it got. It keeps the `end`
  of the first part, and stops at a part with `end` 0, at an empty part, or
  once it holds a row at or past the `end` it kept. Cells that start
  faster than the host reads so never make a listing endless.
- **Why not one long reply of several frames?** The kernel would hold the
  whole list, or its loop, until the last frame left. A part is a request
  like any other, so others are served between two.
- **Why 64 KiB?** It holds 1,236 plain cells, so a small host's `ps` stays
  one round trip and 65,536 cells take 54. It also bounds how long a part
  keeps the kernel (D4) and the serial line.

## D2. What a listing shows

- A cell appears at most once: numbers rise from part to part and are
  never used again.
- A cell that is there from the first part to the last appears: its number
  does not change, so the part that passes it holds it.
- A cell that starts meanwhile may appear, and one that ends may appear as
  running, ended or not at all. Each row is true when its part was made.
- Module children enter the host's table when the host asks for a list.
  They are entered at the first part (`from` 0) only.

## D3. `ps --tree`

- The host collects every part, then draws the tree.
- Between two parts a cell can move, so the rows can name a parent that is
  missing or, after two moves, name each other as parents. Today's drawing
  starts from the roots, and would leave such a pair out. It prints a row
  no root leads to at the top level, once.
- `ps` stays a list of what was seen, not a snapshot of one instant. An
  exact one would need the kernel to stop every cell for the whole listing.

## D4. How long a part holds the kernel

- Each row looks up its parent's and its root's numbers by walking the
  table, so a list of `n` cells takes `n * n` steps, and entering module
  children the same. A scoped list walks it for each cell too.
- The part builds one table from kernel cell to number, sorted, and looks
  up in it. A part then costs one pass over the cells, plus its rows.
- A benchmark shows it: the kernel's time for a part, with 1,000 cells and
  with as many as the VM holds, before and after.

## D5. The other replies that grow

- **`module request`** forgets the lockfiles it replies with, so it needs
  no `after`: the kernel gives those that fit and keeps the others for the
  next request. Fixed on its own, without a protocol change.
- **`modules`**: the operator alone loads modules, and 65,536 children take
  256 KiB of it, which leaves room for over 3,700 modules. Kept in one
  frame. A `CELLS_MAX` of 262,000 would fill the
  frame with children alone, so well before that it would need parts too.
- **`cells`** (the replies of `fork`, `resume --tree` and others) takes 4
  bytes a cell: 65,536 fit, and up to 262,000 would.

## Versions

- The host uses parts only with a kernel that says the new version in its
  hello. With one before, it sends today's `list`, `grants` and
  `approvals`, whose replies a full frame still refuses.
- A client of the version before, on a new kernel, gets today's replies.

## Risks

- `rhizo ps` on a host with many cells takes several round trips, each the
  time of a request. The benchmark of D4 records the whole listing too.
