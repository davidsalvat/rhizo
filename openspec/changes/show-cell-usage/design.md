# Design

Read, not measured, unless a figure says where it comes from.

## The threat

Nothing new is readable from inside a cell: no file, no call, no count of
another cell. A scoped client gets the use of the cells of its subtree and of
no other; it already reads what they print, so it learns how busy they are
and how large. What it must not learn through its own cells is what other
domains do. So memory is what the cell's own quota counts, not the frames it
happens to share, and no row shows a total of the VM. CPU time per second
does fall when others are busy, which any program can see today by timing
itself. Labels
and image names were chosen by others: they are shown as text on a terminal
and escaped in JSON.

## D1. What is shown, and where it comes from

| Column | From | Unknown when |
|---|---|---|
| CPU time, and for how long it is counted | the scheduler's count (D2) | first asked now; suspended and never asked before; no room for its entry |
| Memory, and its limit | the cell's meter; suspended: what its snapshot holds. The limit is the tree's, as `ps` shows it | |
| of which files | the bytes its own files take | suspended |
| Sockets and descriptors, and their limits | its file table | suspended |
| Model sessions, tokens in their contexts | the sessions' table | suspended; tokens: one session's ids no longer kept |

The bytes of a volume a cell has mounted are in its memory, as the quota
counts them, and not in its files: to tell them apart the kernel would take
the volume's lock while it holds the host's.

What is not known is a dash in the table and `null` in JSON, never a zero.
Templates and ended cells have no row.

Memory follows the rule of the quota: a copy counts all that it maps, shared
with its source or not (`count-inherited-memory`). So the rows can add up to
more than the VM has, and the help says so. The number to compare with the
VM is the summary's.

## D2. CPU time

Three accounts exist, and none serves as it is:

- **The scheduler's shares** (`Sched::charge`, `fair.rs`) count the whole of
  a cell's work, with its filing. But they exist only while a cell has a
  weight, a CPU cap or a parent: a VM of plain roots is scheduled round
  robin, without them. They keep a cell's time divided by its share, which
  changes with the tree; exact nanoseconds only per domain.
- **The quota's count** (`check_cpu_quota`) exists for cells with a CPU time
  limit, and misses a fixed part of every slice (#617, #662). A cell that
  makes its slices short would look several times quieter than it is, which
  is the cell one looks for.
- **`cost.rs`** is per CPU, in profiling builds.

So the scheduler gets a **count per cell asked about**, fed where the shares
are fed: the same slices, from taking the cell to giving it back, on each CPU
that runs it. It is a `BTreeMap` of cell and nanoseconds beside the shares, as
the scheduler keeps its waiting cells, and it is not there until the first
question.

**What it costs those who do not ask: nothing.** A CPU that gives a cell
back tests today whether cells share by weight (`shares().is_some()`,
`by_weight()` in `requeue_charged`). That one test becomes "does anybody count
slices", for weights or for this. Round robin with a count charges and queues
as round robin: the count never changes who runs next.

**What it costs after a question:** a clock read and a search in the table at
the end of each slice, for every cell of the VM, counted or not. Task 1.2
gives the figure.

**One look does not cost for ever.** The count stops once nobody has asked for
ten minutes. The slice that ends past that time finds out, since it has just
read the clock: nothing else has to look, and a VM where no cell runs pays
nothing meanwhile. From then on nobody pays, and the next question starts
again, with `counting` and a new time since when; it checks the time too, in
case no slice ended meanwhile. A program that asks at
least every ten minutes never sees it. What is left: a scoped client that
keeps asking keeps the whole VM paying that figure.

**Considered: a mark in the cell**, counting through the quota's branch
("counted, but no limit"). Only the cells asked about would pay. But it has
the quota's blind spot, and it is state of the cell, which snapshots, copies
and limits must each be taught not to carry. A table by the kernel's number
of the cell carries nothing: a copy has a number of its own, so it starts at
nothing, and a file has none.

**Its life.** The number of a cell changes when it resumes. The control
kernel's row of the cell keeps what was counted before the suspend and adds
the two, so `rhizo stats` shows one time across suspends. A cell loaded from a
file starts at nothing. What the row keeps names the start of the count it
belongs to, so when the count stops no row has to be visited. A cell counted
before a suspend goes on being counted when it resumes, without a question;
what it runs between the resume and that step is left out.

**Only a cell that lives gets an entry**: it is made while the cell is held,
so a question about a number no cell has leaves nothing behind.

**Short of memory.** The table grows under the scheduler's lock, where it
cannot fail. So the kernel looks for 16 KiB of free memory before, by the
rule of the lists, and an insertion needs less: a node for each of at most 7
levels. Without that room there is no new entry: the CPU time stays unknown,
and the rest of the row is shown.

**No step grows with the cells counted** (bounds from the structure, not
measured):

| Step | Under the scheduler's lock |
|---|---|
| A slice ends | one search: at most 7 nodes of up to 11 entries, at 262,144 cells |
| A cell ends or suspends | one removal, along the same 7 nodes; in a sorted vector it would move up to 1 MiB at 65,000 cells |
| A question adds a cell | one insertion, along the same nodes |
| The count stops | the table is moved aside, whole |

The table moved aside is freed by the control loop, outside the lock, an entry
at a time and for at most 5 ms a pass. Ends in bulk (`kill --tree`) add one
removal to each cell's own end, inside the parts of `tree-in-parts`.

**How exact.** A slice counts when it ends, so a running cell's figure can be
one slice behind on each CPU it runs on. Work the kernel does for a cell
after it ended, and waking its threads when a socket changes, is in no
account today, and not in this one.

**The first question** starts the count for each cell it shows: their CPU
time is then unknown, and the table says `counting`. A second one shows the
time and since when. Percentages are left to who reads twice.

## D3. The request

`usage {from, cell}`, version 17: every cell from a number on, or one. The
reply is in parts by the rules of `list` (at most 64 KiB, smaller when memory
is short), with rows of its own: `list` does not grow, and neither does what
`ps` costs. A row names its cell, and nothing of the tree or the image; the
client puts the names of `list` beside them.

The kernel reads a row with `Host::with_live`, as a change of limits does. A
cell that sleeps, waits, is parked or is queued is read where it is, under the
lock, which is let go between two rows; it is not woken. Only a cell that a
CPU runs at that moment is waited for, until it leaves its system call.

**What a part may take.** It stops at the first of these, and always gives at
least one row:
- 64 KiB of rows: some 600, so about 110 parts for 65,000 cells (estimated,
  at 100 bytes a row);
- 2,048 numbers examined, shown or not (`PART_ENTRIES`);
- 5 ms, the clock read after each row, as #624 bounds a look at requests.

So a part takes 5 ms and one row, and that row may wait for one system call of
its cell, whose length is `bound-long-calls`' to bound. The next part is a
request of its own: between two, the run loop goes round as between any two
requests, and cells run. `list` has no such limit of time because it waits for
no cell.

A scoped client gets its subtree, and a refusal for a cell outside it.

**Not audited**, as `list` is not: it changes nothing in any cell, and a
program that asks every second would push records that matter out of the
64 KiB that wait for the host. That the count starts is no change a cell can
see or use. A scoped client's refused question is audited, as its other
refusals are.

A kernel before version 17 has only the summary: `rhizo stats` prints it and
says that the table needs a newer kernel; `rhizo stats <id>` and `--json`
fail.

## D4. For programs

`rhizo stats --json` prints one object per line: the VM's summary first, with
`"kind": "vm"`, then a `"kind": "cell"` per row. Bytes and nanoseconds as
integers, the names as in the table's columns, `null` for unknown. Fields may
be added later; none changes its meaning.

## D5. What shows that nobody else pays

`cell.syscall_insns`, the counts of a switch between cells
(`cell.switch_insns`, `cell.switch_domains_insns`, `cell.channel_rtt_insns`)
and `cell.loopback_rtt_insns` unchanged on both architectures.
`control.roundtrip_us` within its spread.
No new gated metric: what the count costs once asked is in the pull request.
