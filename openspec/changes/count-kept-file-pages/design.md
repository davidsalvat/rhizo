# Design

Figures of pages kept are of x86_64 in QEMU, with throwaway tests.

## Context

| Program, its files private | Pages kept | Counted for the cell |
|---|---|---|
| "hello", linked dynamically | 581 (2.3 MiB) | 61 |
| Debian's `python3` | 2,480 (9.7 MiB) | 1,292 |
| CPython with numpy | 12,330 (48 MiB) | 20,103 |
| Node.js | 27,654 (108 MiB) | 13,783 |

With the same files published by the host, a domain keeps none of them.

The pages of the middle column are on no cell's account. A limit cannot hold
while a cell can map them, so a cell with a limit has to map copies of its own.
What is left to decide is who else may still share private pages.

## D1. Only published pages are shared

A page of a private file is a copy of the mapping cell's own, taken from its
frames and counted like anonymous memory. The pages the host published are shared
by every cell, as today.

Those are the pages of executables and libraries in published files, filled when
they are published. Other published files (`ld.so`'s cache, data files) have none:
a domain that maps one keeps its pages for itself today, and each cell will have
its copy.

**A published page that gave way comes back.** Short of memory, the frames of
published pages no cell maps go, pinned or not. If nothing filled them again,
one shortage would make every later start of the host's programs slower and
charge the whole program to each cell, until the host published them again,
which it has no reason to do. So the pins now mean something: while a
publication pins a page, its entry (name and pins) outlives its frame, and the
next mapping fills it for all, on the host's account. The memory for it is
asked as at publication, so never from the kernel's reserve or what is set
aside; without it the mapping takes a counted copy and a later one tries again.
A page published without memory for it is pinned too, and filled the same way.

What cells can make the host spend so is bounded by what it published. What a
cell can learn grows in one way. Today a slow map of a published page says that
memory was short since its own domain last mapped it, as each domain filled its
own. Now the first cell of any domain fills it for all, so a fast map after a
shortage says that some cell mapped the page since. A cell that can bring the
shortage about may so ask which published pages others use. It learns nothing
new: the frames are shared by every domain, and timing the CPU's caches on them
tells the same, line by line and without a shortage (accepted: hardware caches).
Nor does it show in what a cell counts, unless memory is still short. On main
such a cell already learns which published pages others map at that moment, as
those stay and hit; this widens it to any time since the shortage. A cell held
to a memory limit cannot bring the shortage about by itself. The other way, the
kernel filling pages nobody asked for, would take memory when it is scarcest.

Trimming walks the frames kept, not the entries, so a cell that asks for memory
in a loop once they are gone pays for no walk.

What a start from files takes to load counts too: `spawn_file` and a child's
start took it from the kernel's frames, on nobody's account (74 frames for
"hello" on x86_64), where `spawn` of a static program counts it. A child loads
under a limit lent from what is set aside for its parent, its own or what the
parent has left if less. The loan ends in the step that enters it in the tree,
or that refuses it, so its memory is set aside for one of the two all along.

**Who loses a shared page.** Every parent and every child has a memory limit: a
cell without one gets no child, module or moved cell, whoever asks
(`Error::Unlimited`). So cells without a limit are alone in their domain, but
for one case: the copies the host makes of such a root. Those share what they
had mapped before the fork, copy-on-write, and go on doing so. They no longer
share a private file that each maps after it. Nor does one cell that maps one
file twice.

That group is small, and keeping private pages for it alone would need the
domain in the key, a bound for each domain, a rule for pages kept when a cell
gets its first limit, copies in parts so that the kernel is not held for 33 ms,
and a rule for whose memory the cache asks for. Without it, a limit set later
finds nothing to convert.

## D2. What goes

| Where | What |
|---|---|
| `rhizo-abi`, `PageCache` | the pages kept by domain, their frames and the count of each domain (`pages`, `frames`, `scopes`, `Scope`, `Key`), the bound (`limit`, `set_limit`), the search for room and its wait (`room`), `drop_unless` and `drop_from`, `PUBLIC` and the `scope` parameters |
| `rhizo-abi`, `FilePages::frame`, `exec` | the domain a page is asked for |
| `kernel`, `cell/pages.rs` | `KEPT_PAGES`, `limit_kept_pages`, `kept_pages_of` |
| `rhizo-fs` | `PageName::is_held`: nothing asks whether a file still holds a published page's block |
| `isolation` | "File pages kept per domain" and "Mapped file pages stay within the domain's kept pages", which `drop-old-file-blocks` changed last |

What stays: the published pages with their pins, `publish`, `withdraw` and
`trim`, and `PageName`, which keeps a published page's key its own, with its
frame or without.

## D3. Nothing needed one frame for its meaning

Read in the code, looking for a mapping that must see another's writes, or that
is told apart by its frame:

- **`MAP_SHARED` of a file** does not exist: `mmap` answers `ENODEV`. All
  mappings of files are private, and a kept frame was never writable.
- **Fork, templates, snapshots** share frames by the reference counts of the
  page tables, whatever the frame came from.
- **Volumes and views**: `Fs::page` gives pages of regular files of the cell's
  own tree only, so no page of theirs came through the cache.
- **`still_shared`**, which keeps a dropped published template's memory while
  a copy uses it, passes over frames of the cache. The private ones are now seen
  as shared, which is what they are.
- **`unshare`** copies every page not published, as before.
- **The mark of a kept frame**, which takes it out of every count, is set for
  published pages only from now on. No row of `count-inherited-memory` D2
  changes.

## D4. What it costs

Nothing for published executables and libraries, forks and copies of templates.
A cell alone on its files takes the memory it takes today, all of it counted:
Node.js on private files maps 162 MiB of which 54 count today, so its limit has
to be that much higher.

Two cells started apart on the same private files, highest memory of the second
start, measured on AArch64, found and with copies: "hello" 52 and 228 KiB,
`python3` 4.7 and 13.7 MiB, numpy 79 and 120 MiB, Node.js 55 and 158 MiB.

### Time

Measured with a throwaway kernel on GitHub's runners: x86_64 with KVM, in
milliseconds; AArch64 emulated with `-icount`, in millions of instructions
(kernel crates built with `opt-level = 2`, so not comparable with the gated
counts). Files private, one CPU, each start to its end. "Found" is the second
start in one domain today; "copies" is what every cell will do.

| | First start today | Found | Copies | Against found |
|---|---|---|---|---|
| "hello", x86_64 | 0.71 | 0.42-0.48 | 0.79-0.85 | +90 % |
| "hello", AArch64 | 1.94 | 0.88 | 1.69 | +91 % |
| Debian's `python3`, x86_64 | 13.6 | 11.9 | 12.6-12.8 | +7 % |
| Debian's `python3`, AArch64 | 69.1 | 62.1 | 66.0 | +6 % |
| CPython with numpy, x86_64 | 82.1 | 71.1 | 84.6 | +19 % |
| CPython with numpy, AArch64 | 419 | 391 | 418 | +7 % |
| Node.js, x86_64 | 65.0 | 41.3 | 55.7 | +35 % |
| Node.js, AArch64 | 11,729-11,878 | 11,423-11,565 | 11,289-13,480 | within its spread |

Node.js on AArch64 differs more from start to start than by its pages; its load
alone goes from 28.6 to 67.5.

- A program that maps the same 8 MiB private file again: 0.05 µs a page today
  and 0.46 µs with copies on x86_64, about 1,000 and 2,700 instructions on
  AArch64; and 8 MiB more memory for each mapping, where today it is none.
- A hundred starts of "hello" one after the other: the last costs what the
  second does, found or copied, and no memory stays behind. A cell cannot
  execute itself: the kernel has no `execve`, so a start by the host stands
  for it.

A cell alone on its files, against the first start of today, no longer fills the
cache but copies a page each time it maps it. On AArch64 "hello" takes 13 % less
and `python3` 4 % less, numpy the same. On x86_64 `python3` takes 6 to 7 % less
and Node.js 14 % less, but "hello" 11 to 20 % more (about 0.1 ms) and numpy 3 %
more. Slower by the last column are, on private files another cell of the domain
has mapped: children started as programs, copies of an agent that each
load a package it installed, and copies the host makes of a cell without a
limit. These costs were accepted by the coordinator before the code.

### Before and after `drop-old-file-blocks`

The base this change's cost is measured from, AArch64 with `-icount`: "hello",
its 467 pages found, takes 887,312 instructions to its end, 884,176 before that
change (+0.35 %), of which 55,296 are the load, 54,592 before (+1.3 %);
`python3` 62.1 million in both. A first start, which fills the cache, takes 1.7 %
less than before it.

## D5. What later changes need to know

- `add-images`: the host must publish an image's files when it loads it, or each
  cell started from it pays its own copy of every page it maps.
- `add-cell-processes`: several processes of one cell running one private
  program would each have a copy. If that matters, sharing inside a cell is for
  that change to propose, counted once in the cell.
- `finite-default-limits`: its rule needs nothing for the cache, as private
  pages are the cell's own frames.

## D6. The gated count

`count-dynamic-start` adds `workload.dynamic_run_insns`, the start of a program
whose pages are published. It goes in first and must not rise here, nor may
`cell.cow_fault_insns`, `cell.child_spawn_insns` and the counts of forks.
