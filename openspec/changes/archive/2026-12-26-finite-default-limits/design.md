# Design: finite default limits

Finding E9 of the security study. The failure to remove is a single cell
that takes all the memory and makes the others fail.

All figures are from x86_64 under QEMU without KVM, on a busy host, unless
they are instruction counts. Memory figures come from a VM of 256 MiB
running CPython cells through `rhizo`. The prototype was built on 470064b
and is not in this pull request.

## D1. Which limits get a default

| Limit | Default | Why |
|---|---|---|
| Memory | The rule of D2 | One cell can stop all the others today |
| CPU cap | None | D7 |
| CPU time, deadline | None | They would end a long agent by surprise |
| Sockets | Already 256 | |
| Descendants | None needed | A cell without a memory limit may have no children (`Unlimited`) |

## D2. The rule: a cell leaves memory free

A cell without a memory limit is refused memory when it would then hold
more than three times what is left free for cells. "Free for cells" is what
the kernel already checks at each page: free frames, less the kernel's
reserve, less what is set aside for cells with a limit.

Each cell that takes all it can gets three quarters of what is left, so `n`
of them leave `1 / 4^n`. About the third runaway leaves room only for
something like `hello`. Left free for cells, of 209 MiB (calculated):

| Runaway cells | Factor 3 (chosen) | Factor 2 | Factor 1 |
|---|---|---|---|
| 1 | 52 MiB | 70 | 104 |
| 2 | 13 MiB | 23 | 52 |
| 3 | 3 MiB | 8 | 26 |
| 4 | 1 MiB | 3 | 13 |

**Not promised:** several cells without a limit can still leave too little for
a new program, or for each other. `--mem` is the answer for cells that are not
trusted.

| | Free before | One cell takes | Left free | A new `hello`, CPython and python-agent |
|---|---|---|---|---|
| Today | 208.8 MiB | 197 MiB | 7.9 MiB | All three refused, `OutOfMemory` |
| The rule | 208.8 MiB | 145 MiB | 58.2 MiB | All three run |

Measured with such cells one after another in another run: the first three
hold 148, 34 and 5 MiB, and 60, 21 and 11 MiB are free in all, 8 of them the
kernel's reserve.

Alternatives:

| Option | What it leaves |
|---|---|
| A fixed cap for each cell (75 % of the VM) | Two cells leave nothing, against 13 MiB. A cap of 25 % leaves more after two or three (105 and 52 MiB) and nothing after four, but it is 52 MiB here: Node.js and numpy do not fit, even alone |
| One cap shared by all cells without a limit | Holds for any number, but the first cell uses it up and every other cell without a limit fails: the same failure, with memory left over. It also needs a counter that every CPU changes at each page. Not measured, as it fails before its cost matters |
| A default reservation | `rhizo fork N 3` of a cell with 64 MiB or more reserved is refused in this VM (32 and 48 MiB pass), and each reservation lowers the number of cells |
| Only cells the operator marks as not trusted | The default stays open |
| A fixed amount kept free for new cells | The first new cell without a limit to need it takes it |

None of these wins with the figures above: each keeps the first failure, or
refuses honest programs that fit today.

The rule needs no counter: the free frames are already read under the frame
allocator's lock to give out the page. While a quarter of all that cells share
is free, no cell can hold more than three times as much. So one comparison
with a number fixed at boot decides, which also covers the kernel's reserve
and the parking watermark. Below it, all is asked in full, out of line.

**The balloon.** The host cannot take frames from the kernel: its balloon
device only reports free blocks (`park-idle-cells`, D8), with no inflate. A
block that was reported is free and counts as free. While a report is being
read, its blocks are out of the allocator and do not count, so a cell could be
refused far from a full machine. Every refusal by the rule, of a page or of
kernel memory, therefore waits for the report and asks again
(`memory::after_report`), as pages do today. The rule is asked only when a
cell takes something, so a cell that asks for nothing new is never ended by
it, whatever others or the host do. If inflating is ever added, frames it
takes will not count as free.

**Why three.** The failure to remove is one cell that stops the others, and
any factor removes it. Two numpy cells must still fit in 256 MiB. And a cell
cannot multiply itself: without a memory limit it can have no children, and
only the host makes copies, so it takes the operator to start each runaway.
Tests hold that: `a_cell_without_a_memory_limit_gets_no_child_by_any_way`
(the tree: children, modules, moves, promotion) and
`a_cell_without_a_memory_limit_cannot_multiply` (a cell and a host copy of it
asking the kernel). Processes (`add-cell-processes`) are child cells, so they
fall under the same refusal.

The factor is what a cell alone may hold against what it
leaves. With one instead of three, a cell alone stops at half (98 MiB, 110
left free). Three costs honest programs least:

| Program | Memory |
|---|---|
| `hello` | Runs with `--mem 1M` |
| CPython script | Runs with `--mem 4M` (the least tried) |
| python-agent, each of its three branches included | Runs with `--mem 8M` (the least tried) |
| Node.js demo | 54 MiB at its peak |
| numpy script | 79 MiB at its peak |

numpy needs 26 MiB left free at its peak, or 79 with a factor of one: two
such cells would then not fit in this VM, as they do today.

## D3. Copies

A copy made by the host shares its source's pages, and its meter starts at
zero. Two things follow.

- **New memory.** A copy gets no allowance of its own to escape with: what
  it takes lowers what is free, which every cell without a limit is measured
  against. A copy may take three quarters of what is left, as any new cell.
- **Pages it shares.** Writing one takes a frame, for the source as for the
  copy, that no meter of a cell without a limit counts. So each such cell
  counts the frames it *copied*, page tables included. The next one is
  refused when that count would pass three times what is left. Copying is
  treated as new memory is.
- **Giving back.** Unmapping a page that others still hold frees nothing, so
  it takes nothing off what the cell holds. A cell was credited for each
  such page: a copy that took all it could, unmapped as much of what it
  shared and started again left 1.9 % of the memory (task 1.2). Now only a
  frame's last holder is credited. A source that unmaps what its copies
  still hold keeps it in its count until it is suspended and resumed: it can
  be told `ENOMEM` earlier. Memory both writable and executable, which gets
  its pages at the first touch, is the one place where that ends it (D6). A
  cell with a limit is credited as before.

**A copy unmapped still counts.** Nothing tells a copied frame from another
once it is mapped, so only what is freed within the write itself (a page
another holder let go meanwhile, small pages joined in a 2 MiB one) is taken
off. The cost: a copy that lives long, wrote 100 MiB of what it shared and
unmapped them all, is ended at a write to a shared page, or to a private
page of a file, once less than 33 MiB is free. The host's next fork of it, or
a suspend and resume, clears that.

**Why not all it shares.** The first design counted what a copy shares as
held. A write cannot return `ENOMEM`: a page refused there ends the cell. A
cell near its most, forked, was ended at its first write to its stack, and so
was the copy. Any cell sharing pages could also be ended because another took
memory.

**Who is refused.** Only a cell that copied more than three times what is
left. One that copied `c` frames goes on while a third of `c` is free,
whatever it holds and whatever others do; when nothing is left, all are
refused, as today.

**What is left.** One cell can ask for three quarters of what it finds and
copy three quarters of the rest: it leaves a sixteenth, not a quarter, and
`n` such cells `1/16^n`. Copying needs pages the host shared with it.

**Why not both in one count.** That would leave a quarter. But a program that
takes memory until `ENOMEM`, and handles it, would then be ended at its next
write to a page it shares. Being told no must not end it.

**When the count goes back to zero.** Without that, a cell the host forks
often would be ended by its own ordinary writes. All the ways, each the
host's alone:

| Event | The count |
|---|---|
| The host forks the cell (`Host::fork`) | back to zero |
| Suspend and resume, or load, in place or not | zero: a new meter, which counts the pages it brings back as used |
| A template made from the cell | the cell is over; each cell from it starts at zero |
| The cell asks for a copy of itself | kept: the kernel makes the copy before the tree refuses it, so the reset is not in what both share |
| The host sets a memory limit | zero, as it is under the limit instead |

**Files.** A copy also shares its source's file data, which the kernel keeps
in blocks. Measured the same way, a copy that truncated a shared file of half
the memory, to write another, left 1.5 %, and one that wrote the shared file
again left nothing (task 1.4). Now both follow the rules above:

- A write to a block that others hold asks by the same count of what the cell
  copied, and adds to it. It is refused, with `ENOSPC`, once that count would
  pass twice what is left, not three times: with the same bound for both, a
  copy that wrote a shared file until refused was ended at its next write to
  its stack. So do the copies of its file tables, each to the whole page below: what is under
  one page is not counted, at most 4,096 times, once for each file or
  directory.
- The cell's files count the blocks they dropped that others still held:
  another cell's files, or a view. A cell without a limit is not credited for
  them. Of a file whose whole record is shared, as when a copy opens an
  inherited one with `O_TRUNC`, that is all of them, without looking at each.
  A mapping, or a page the page cache keeps, holds a frame and not the block
  (`drop-old-file-blocks`), so data mapped and dropped comes back in full.
  This count depends on it: whatever holds a block besides a file or a view
  makes it look shared, so a page cache that held blocks again would refuse
  honest cells. `data_mapped_and_dropped_comes_back` fails then.

The count of dropped blocks is of the files, not of the memory limit, so that
`count-inherited-memory` can use it for every cell. It is not saved.

A cell has no request to suspend, resume, load or fork another; what it may
ask for (children, modules, moves in the tree) makes no cell without a limit.

The count is not saved: the snapshot format does not change.

**Shown (task 1.2).** Two holders of half the memory that each write 22.5 %
of it: without this, 5 % stays free and none is refused; with it the second
is, and a new cell of 10 % runs. The same with cells of a template. A copy
that trades shared pages for new ones leaves 13 %. A cell
that holds 85 % is forked, and it and its copy go on; so do one of 72 % and
its three copies.

A cell cannot make copies of itself without a memory limit. With one, its
children come out of its own budget, as today.

## D4. Resume, load, bundles

A cell that comes back holding more than the rule allows, from a larger VM
for example, keeps all of it: nothing it held is refused, and it gets no more
until it holds less or more is free.

The restore must therefore not go through the rule. The first prototype did
send it there, and a fork right after a resume failed: the page tables of
the restore were refused. Pages of a cell without a limit are restored by a
path of their own, so this is settled by type and costs nothing when it
runs. #565 does the same for cells with a limit, with a count of what is
still to come; this change follows it and does not touch that count.

Loading still needs the file's memory to be free, as today.

## D5. What the kernel needs to act on the cell

With the cell at the most it may hold (148 MiB, 60 free):

| | Today, 197 MiB held | With the rule |
|---|---|---|
| `kill` | Works | Works |
| `suspend` | Refused: the snapshot does not fit | Works |
| `resume` | — | Works |
| `fork N 3` | Works | Works, also right after a resume |
| `save` of the suspended cell | — | **Refused: the file does not fit** |

`save` builds the whole file in the VM's memory before sending it, so a cell
that holds about half the VM or more cannot be saved. The check is the same
without the rule (by reading). A factor of one did not make it fit either (115 MiB of snapshot,
110 free). Nothing is lost, as the cell stays suspended, but it cannot leave
the VM. The answer is to send the file in parts, which is a change of its
own (#596). This one does not claim to cover `save`.

## D6. What ends, and what a user sees

At the rule the cell gets what it gets today when the machine is full:

- `mmap`, `brk`, a file or a socket: `ENOMEM` (or `ENOSPC`). CPython turns
  it into `MemoryError`.
- A page it had mapped and now writes: the cell ends as `faulted`.

What changes is that this can be told apart:

- The audit record of the cell's end says whether the rule or a full machine
  refused the page, or the cell's own limit, how much memory counts for the cell and how much it
  copied of what it shared (a copy inherits what it shares: that counts for
  nobody). The cell asks once more for the page before it ends, off the path
  of the faults that get theirs, so the reason is that of this page and not of
  an earlier refusal. The record has free text for
  it, so the protocol stays. Only readers on the host see it, through the
  same screen filter as the other records; the cell is told nothing.
- `rhizo run` prints that and names `--mem`. The end it receives has no room
  for a reason, so it reads the record from the audit log on the host.
- An `ENOMEM` alone leaves no record: the program may handle it, and a new
  kind of record would need a protocol number.
- `rhizo ps --tree` shows `mem up to 75% of free (default)` for a cell
  without a limit. `rhizo` knows how it started the VM, so the kernel is not
  asked.

`--mem` gives a cell memory of its own, more than 75 % if it is free.
`rhizo up --unlimited` turns the rule off for the VM, prints that one cell
can take all the memory, and records it in the audit log. There is no option
to change the factor until someone needs one.

**What a cell can learn.** What the rule lets a cell hold depends on what
the others hold, so it can measure their use. It can today, by filling the
machine. Cells with `--mem` learn nothing, as today: use it for domains that
must not see each other.

## D7. No CPU default

A cell that sleeps 1 ms at a time, beside others that never stop. How late
it wakes, in ms: the median of 201 sleeps, then the middle one of three runs.

| Spinning cells | 1 CPU: round robin (today) | By weight | 0.5 CPU cap on each spinner | 4 CPUs: round robin (today) | By weight | 0.5 CPU cap on each spinner |
|---|---|---|---|---|---|---|
| 0 | 0.3 | | | 0.3 | | |
| 1 | 40 | 21 | 2.2 | 2.9 | 2.5 | 2.7 |
| 4 | 101 | 44 | 39 | 58 | 20 | 3.0 |
| 8 | 189 | 55 | 41 | 61 | **754** | 21 |

- Nobody is stopped: the cell runs late, it does not fail. That is not the
  failure this change removes.
- A cap helps while spinners are few, and takes half a CPU from an honest
  program that is alone.
- Sharing by weight helps on 1 CPU at no such cost, but is far worse in one
  case, 8 spinners on 4 CPUs. That was passed to the scheduler's owner.

So this change sets nothing for the CPU. Always sharing by weight is the
next step, as a change of its own once that case is fixed, with its cost in
`cell.switch`. It also depends on the known gap by which a cell with limits
gains CPU by making children; a cell without limits can make none.

## D8. Where it lives

The rule has to be in the kernel, on the path that gives out a page: the
host sees no page taken. `rhizo up` decides whether it is on, through a boot
option. A kernel started without the option has no rule, so the in-kernel
tests keep their meaning, and those of this change turn it on. The benchmark
kernels pass the option: what is measured is what `rhizo up` runs.

It is not a value sent with each cell, for two reasons: a cell that arrives
by `load`, a bundle, a template or `fork` would each need it, and it would
need a protocol number and a snapshot field.

## D9. Cost

Instruction counts of the prototype, rule on, against the same tree without
it. The gate is +2 % over the baseline.

| Metric | x86_64 | AArch64 |
|---|---|---|
| `cell.track_fault` | 334 to 335 | 272 to 276 (baseline 271) |
| `cell.cow_fault` | 1,016 to 1,060 (baseline 1,072) | 1,072 to 1,104 (baseline 1,088) |
| `cell.resume_touch` | within 0.05 % | 47,838 to 47,877 (baseline 48,740) |
| `cell.pipe_rtt` | 1,689 to 1,681 | 1,525 to 1,515 |
| `cell.spawn` | 8,349 to 8,421 (baseline 8,289) | 5,612 to 5,668 (baseline 5,984) |

No gated cell metric passes the gate. The tightest are `track_fault` and
`cow_fault` on AArch64, both at 1.5 to 1.8 % over the baseline. The check
of inherited pages is what `cow_fault` pays for.

A first version asked for the frame count twice when a pipe or file took
memory, and `cell.pipe_rtt` rose 3 %. The rule and the existing check are one
question under one lock.

## D10. A share of identifiers (#566)

Not here. This rule works because memory comes back; an identifier never
does, so what is left free says nothing useful about it. It needs a count
that only grows, kept in the tree for each root, as #566 says.

One thing from here helps. A cell without a memory limit can have no
children, so only roots with limits ask for identifiers in this way. The
figure can be set where those limits are, and cells without limits need none.

## D11. What must keep working

The demo, `docs/demo.md`, the README's commands and the `control` tests use
no option that changes. None is expected to need an edit. The implementation
runs them with the rule on and names any that does.
