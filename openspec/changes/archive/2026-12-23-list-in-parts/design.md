# Design: lists in parts

## Context

- A frame's payload is at most 1 MiB (`MAX_PAYLOAD`). A reply past it goes
  out as a refusal.
- The host numbers cells from a counter that only rises in a boot. The
  kernel's table keeps them in that order, and a number is never used
  again. Approvals have a counter of their own. A grant's number is its
  slot in the kernel's table, from 0, and is used again once it is revoked.
- A scoped client gets `list` of its subtree through the same reply.

Sizes, from the encoding (the reply itself takes 13 bytes):

| Reply | Smallest row | Largest row | Rows of the largest in 1 MiB |
|---|---|---|---|
| `list` | 20 (ended), 49 (running, no name), 53 (`idle`) | 10,898 | 96 |
| `grants` | 24 | 92 | 11,397 |
| `approvals` | 21 | 857 | 1,223 |
| `modules` | 81 | 209, and 4 for each child | see D5 |

## D1. The request and the reply

- `from { from, request }` wraps one of `list`, `grants` and `approvals`,
  as `scoped` wraps a request: only rows numbered `from` and up are wanted,
  in rising order. `from` itself is wanted because grants start at 0. The kernel refuses it around any other request, and
  `scoped` may hold it (never the reverse).
- The reply is the body of the request it wraps, in a
  `part { next, end, left_out, body }`. The kernel stops before the row that would
  pass 64 KiB of rows, and after examining 2,048 entries (D4). The largest
  row is far below 64 KiB, which a compile-time check keeps true, so a part
  always gets further than the one before.
- `next` is the first number not examined, which the next request gives as
  `from`. A scoped part can hold no row and still go on.
- `end` is above every number there is when the part is made, or 0 when
  this part examined every entry.
- The host keeps the smallest `end` other than 0 it got, which is that of
  the first part once module children are entered (D4), and stops at a part with
  `end` 0 or whose `next` is at or past the `end` it kept. A part that gets
  no further, or more than 256 that send it back to the start, is an error:
  a kernel cannot keep the host asking for ever. Cells that start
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
- A grant's number can be used again, so a grant made while the list is
  read may take the number of one already passed, and not appear. One that
  is there throughout appears once, as a cell does.
- A cell that starts meanwhile may appear, and one that ends may appear as
  running, ended or not at all. Each row is true when its part was made.
- Module children enter the host's table when the host asks for a list, at
  its end (D4). One that was there before the listing but not yet entered
  gets its number before the first row is sent, so the listing reaches it.

## D3. `ps --tree`

- The host collects every part, then draws the tree.
- Between two parts a cell can move, so the rows can name a parent that is
  missing or, after two moves, name each other as parents. Today's drawing
  starts from the roots, and would leave such a pair out. It prints a row
  no root leads to at the top level, once.
- `ps` stays a list of what was seen, not a snapshot of one instant. An
  exact one would need the kernel to stop every cell for the whole listing.

## D4. What a part costs the kernel

Today each row finds the host's numbers of its parent and root by walking
the table of cells, so a list of `n` cells takes `n * n` steps. Entering
module children does the same, and a scoped list walks the table for each
cell once more.

**No table of every cell.** A sorted table from kernel cell to host number
would take 8 bytes a cell, 512 KiB at 65,536 cells, for each part, and `ps`
is what an operator runs when memory is short. Two ways without it do not
work: a tree node has no room for the host's number (it fills its 64 bytes,
`cell.idle_bytes`), and the host's table is not in the order of kernel
cells, since module children enter it late.

**One pass for what the part names.**
- The part starts at `from` by binary search, since the table is in number
  order.
- It writes its rows with the kernel's identifiers of parent and root, and
  collects those: at most two a row. A row that names a parent and a root
  takes at least 49 bytes (the row of an ended cell, the shortest, names
  neither), so there are 2,674 at most. Sorted, they take 21 KiB with their
  numbers, whatever the number of cells. The lookup is made for the names
  the rows do hold, so no row can pass a bound on them.
- One pass over the table then finds the number of each.
- **Entering module children** uses the same pass. Kernel identifiers only
  rise and the tree is in their order, so the kernel remembers the highest
  it has looked at and considers only the module children after it. It
  looks them up 2,048 at a time and enters those the table does not have.
- **`ps` works when memory is short**, which is when an operator needs it to
  choose what to end. The kernel knows what a row will hold before it makes
  it, and first checks that memory has room for it, its names and its share
  of the frame. When there is no room for one more row, the part ends there
  and the next one goes on. Only a part that cannot hold one row is refused,
  with `no memory`. Beside the rows, 64 KiB must be free: one page for each
  size of block of the kernel's heap.
- The kernel's heap takes any free frame. So a list can use the 8 MiB the
  kernel keeps back from cells, and also what is set aside for reserved
  domains, which it gives back once the part is sent.
- Module children that memory has no room for are left for a later request.
  A list of cells then shows the others, and each part says how many it leaves
  out (`left_out`; for a scoped client, those of its subtree). `rhizo ps`
  prints that on standard error. A list of grants or approvals is refused
  instead, as it would name a child without a number.

**No module child is missed.** The kernel looks only at the numbers above the
last one it saw. That is enough because a cell enters the tree as a module
child in the operation that draws its number (a child asked for, a copy, a
resume, which draws a new one), and a listing never runs during one. A cell
that is loaded and waits, or is moved, enters the tree as a plain child, and
the host already has it in its table. Moving a cell never makes it a module
child.

**Time expected at 65,536 cells**, counted from the steps, not measured:

| Work of one part | Steps |
|---|---|
| One pass over the table, each cell sought among 2,674 | about 0.8 million |
| Roots of 1,236 rows at the deepest level (16), by binary search | about 0.3 million |
| Scoped: 2,048 entries examined, each at the deepest level | about 0.5 million more |

At 1 to 3 ns a step that is 1 to 4 ms a part, and up to 5 ms scoped at the
worst. A first part takes one more pass for every 2,048 new module
children, so it enters at most 2,048 of them. While more are left, it
sends no row, with `next` 0 and `end` the highest 32-bit number, and the
host asks again from 0. Making 2,048 cells takes far longer than a part, so
this ends. The bound is **10 ms for one part**.

**Measured** natively on x86_64 (release, the same steps on `rhizo-cap`'s
tree and `rhizo-control`'s parts, 65,536 cells in chains of 16; no VM here
holds that many). The machine ran four times more work than it has CPUs,
so the least of 200 runs is the cost and the median shows the crowding:

| One part of 65,536 cells | Least | Median |
|---|---|---|
| Plain, 1,236 rows | 2.3 ms | 6.5 ms |
| Scoped, 2,048 entries and no row | 1.6 ms | 1.9 ms |
| Scoped, the worst: 812 entries, then 1,236 rows | 3.7 ms | 8.4 ms |

With 8,192 entries a part, a scoped one without a row took 13.6 ms (median),
which is why it is 2,048. The whole list takes 350 to 380 ms in 54 parts.
Before the change, finding the names of 16,384 cells alone took 840 ms.

## D5. The other replies that grow

- **`module request`** forgets the lockfiles it replies with, so it needs
  no `from`: the kernel gives those that fit and keeps the others for the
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
  time of a request. 65,536 plain cells take 54 parts. The benchmark of D4
  records the whole listing too.
