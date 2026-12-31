# Design: mark the zero pages of a template

## D1. A bit of the entry says that the page is zero

Bit 54 of a leaf, which the CPU ignores (Intel SDM 3A, 4.5: bits 52 to 58). The
mark is a hint: without it the page is read as before.

- **Only on pages that take no write as they are.** A writable page that gets
  the mark becomes copy-on-write in the same write of the entry. Making an
  entry writable takes the mark away, in the one function that does it
  (`with_leaf_writable`), so a new caller cannot forget it.
- **Entries built from their flags have none**: a change of permissions, a
  join, a page zeroed anew. A split keeps it for the parts not written.
- **Copies have it.** Forks, templates, parking, and copies into another domain
  copy the entry as a word.
- **Not marked**: pages of a file, write-or-execute pages and pages the cell
  may only read.
- **A table's entry is no leaf.** Bits 52 to 58 count copies there, so
  `with_table_writable` leaves them alone.

## D2. Marked in steps, after the freeze

`freeze` and `load_template` only note the template. The boot CPU then marks it
in the host's loop, where it would wait otherwise.

- **A step** reads 2 MiB of pages at most, and walks at most 512 entries. Most
  pages that are not zero say so in their first line. No lock of the host is
  held.
- **Between two steps** the loop looks at everything it looks at after a slice:
  cells that became runnable, requests, ended cells and the run's stop
  condition. A request that comes during a step waits for that step at most.
- **No step while a cell waits for a CPU, whichever may run it.** The test is in
  one place (`wait_or_poll`) and asks the scheduler for all queues. The boot
  CPU finding nothing to run is not the same: with exclusive CPU sets a cell
  may be queued for others. It then looks again after a slice.
- **No long wait before the end.** While a template is still to be marked the
  loop does not wait, or waits one slice.
- **A run still ends.** A step is the only new reason to go on, and the steps
  end. The wait of a slice comes only while a cell is queued, and a run did not
  end then before: `take` says there is nothing left only when no queue holds a
  cell. None stays queued for good, as exclusive sets leave no cell without a
  CPU it may run on.

### Known limit

A host whose boot CPU is never idle marks nothing. Copies then read as they did
before this change, which costs what it did; nothing is wrong.

## D3. What happens to a template half marked

| | |
|---|---|
| It is dropped | It leaves the list of those to mark in the same call, so the list never holds more than there are templates, however busy the host is. |
| Two at once | One after the other, in the order they were frozen. |
| A copy of it is frozen | A template of its own. Pages that have the mark are not read again. |
| It is saved to a file | Its pages are read, not its marks: snapshots have no place for them. A template loaded from a file is marked by the same steps. |
| It is published, or moved to another domain | Its tables and entries stay as they are, and the steps go on. A copy in another domain copies entries and bytes. |
| It is thawed or suspended | Neither exists: a template never runs again, and `suspend` refuses it. |

## D4. Copies made on other CPUs meanwhile

A copy shares the template's tables. When it first writes, it copies the tables
on the way, on its own CPU, while the boot CPU may be marking one of them. No
lock orders the two, and none is needed:

- The template holds a reference to each of its tables. While it does, nobody
  else is the only holder, and only a table's only holder changes its entries,
  with one exception: whoever copies a shared table makes the leaves in it
  copy-on-write.
- So two writers can meet at one entry, and both only take the permission to
  write away. Neither changes the address. Each writes a whole word made from
  one it read.
- If one write is lost to the other, a mark is lost, or an accessed bit. The
  entry forbids writes and is copy-on-write in either order.
- Reference counts are not touched by the marking. The copier counts the pages
  by the addresses it reads, which do not change.
- The bytes the marking reads do not change either: a page of the template has
  the template as a holder, so a copy's write goes to a page of its own.

A copy that took its tables before a mark was set has no mark there, and reads
that page as before.

## D5. The benchmark

Node's benchmark waited 50 ms between the freeze and the first copy with the
CPU held. It now runs the host's loop in that time. That is what a host in
service does, but one that is idle: the marking is done before the first copy,
so `workload.node_warm_us` is the best case.

`workload.node_warm_us` in milliseconds, medians of 40 rounds on one machine of
each class, the same benchmark for every kernel (QEMU microvm):

| | 6975P-C | EPYC 7763 | EPYC 9V74 | EPYC 9V45 |
|---|---|---|---|---|
| Before the advice gave zeros (919be2f) | 5.59 | 5.96 | 5.00 | 4.10 |
| Since (ac11ff2) | 7.10, +27.5 % | 8.07, +35.4 % | 6.66, +32.1 % | 5.54, +35.5 % |
| With this change | 6.04, **+8.0 %** | 6.44, **+8.0 %** | 5.47, **+8.5 %** | 4.50, **+10.4 %** |
| With this change, but no marks yet, against ac11ff2 | +0.5 % (27/40 up) | 0.0 % (20/40) | +1.3 % (23/40) | 0.0 % (20/40) |

Percentages are medians of the rounds' own ratios, against 919be2f where not
said. A second 9V74 kept 10.6 %. With the JIT, 9 to 15 % stay.

- **What the advice really cost** was 1.4 to 2.1 ms in a turn. `add-bun-workload`
  estimated half a millisecond per thread that ends and did not multiply it by
  Node's five.
- **8 to 11 % stays.** The pages still read (D6) are part of it; the rest is not
  traced.
- **No marks yet** is what a host never idle on its boot CPU pays: what it paid
  before.
- The bytes read in a turn go from 41.8 MB to 10.4 MB.
- All 107 steps are done before the first copy. They take 1.4 to 2.2 ms
  together, the longest 0.09 to 0.12 ms, beside a slice of 10 ms.

A template of 100 MiB written, medians of nine on EPYC 7763, 9V74 and 9V45
machines:

| | The freeze | Until its marks are done | The longest step |
|---|---|---|---|
| Every page has other bytes | 24 to 27 us | 25 to 30 us | 11 to 12 us |
| Every page is zero | 4 to 5 us | 2.9 to 5.1 ms | 0.08 to 0.13 ms |

The marking adds nothing to the freeze, which only notes the template.

## D6. What stays

The first 2 MiB page of each stack is not all zero, since the thread used its
top. It has no mark, and its 510 or so unused parts are read as before: a
quarter of the 8 MiB.

`breakdown.laptop.resume_turn_max_us` rises by about 260 us on QEMU and Cloud
Hypervisor. The benchmark kernel holds one more program (`thread_ends`,
0.9 MB), so one of the five resumed turns is now the first to use a new 2 MiB
of the VM's memory. The base kernel with that program alone does the same,
counted under emulation on `microvm`. The time is likely the host backing that
memory, which is not measured. It happens once per 2 MiB of memory a VM uses
for the first time, whichever turn comes to it, and is not a cost of the marks.
