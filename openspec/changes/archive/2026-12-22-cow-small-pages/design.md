# Design

Decided by the coordinator: specs first, in this change; the snapshot
format stays as it is (a change would need a version reserved first);
no change to `kernel/src/cell/{live,sched,host}.rs`; no regression of the
instruction counts of `switch`, `spawn`, `child_spawn`, `loopback_rtt`
and `fork`, nor of `laptop.memory_bytes`, unless justified in writing;
the optimization ships with a metric in `cargo xtask bench`, added to
`bench/baseline.json` in this change. Everything below was settled here,
choosing the fastest correct option (rule 7).

## D1. Split a shared 2 MiB page on its first write

A write fault resolved by `PageTable::resolve_write` on a 2 MiB entry
whose frame has another holder used to copy 2 MiB (or 512 frames of
4 KiB with no 2 MiB block free). Now it:

1. allocates two 4 KiB frames: a last-level table and the copy;
2. asks the frames to count the page through its 4 KiB frames from now
   on, adding 510 references for this hierarchy (`Frames::split`, D2):
   the large entry's one reference becomes 511, one per small entry;
3. fills the table: 511 entries map the 4 KiB parts of the same 2 MiB
   frame, read-only and copy-on-write, with the large entry's
   permissions; the entry of the written part maps the copy, writable;
4. replaces the large entry break-before-make: cleared, its translation
   flushed (one `flush_page` of the 2 MiB address, as a copy flushes
   today), then the table entry written.

A later write to another part of the split page faults on a 4 KiB entry
and copies 4 KiB, dropping one reference to the page, as any shared
4 KiB page does. A write to a 2 MiB page this hierarchy holds alone is
made writable in place, as today.

Where the frames cannot count so (`split` refuses: the default of
`Frames`, or a count that cannot take 510 more), the page is copied whole
as before. That keeps every other `Frames` working unchanged and keeps
the copy into 4 KiB pages for fragmented memory (spec `fork`) as the
fallback it was.

Options considered:

- **One reference per table** (the small table holds one reference to
  the 2 MiB page, its entries none). Counts stay small, but every walker
  that frees, shares or asks about a leaf (unmapping, snapshot capture
  and restore, page cache, copies into other domains) would have to
  know which 4 KiB entries hold no reference of their own. Rejected:
  many call sites to change, and the 4 KiB part at the page's own
  address would be counted ambiguously.
- **Per-frame counts after a split** (each 4 KiB frame its own count,
  large holders holding 512). A large entry would then share or free 512
  counts at a time, with a size-aware `share` everywhere. Rejected: more
  work on fork and teardown, and the same ambiguity at the page's
  address.
- **Count on the 2 MiB page, one reference per entry** (chosen). Every
  existing caller of `share`, `free` and `is_shared` on a 4 KiB address
  stays correct without change (D3), and nothing is ambiguous: any
  address within a split page names the page.

## D2. How the kernel counts a split page

`kernel/src/cell/frames.rs` keeps `extra: Vec<u16>` (references beyond
the first, per 4 KiB frame). A split page marks each of its 512 frames
with the value `SPLIT` (`u16::MAX`; ordinary counts now stop at 65,534
instead of 65,535) and keeps its references in `split: Vec<u32>`,
indexed by the page's number (address / 2 MiB): 1 KiB of counts per
512 MiB of memory, grown on demand like `extra`.

- `share`, `try_share`, `is_shared` and the drop of a reference read
  `extra` as before. Only a frame with `SPLIT` takes the other branch,
  and it goes to the page's count, whichever 4 KiB frame was named. The
  paths of frames that are not split (`extra` 0 or a small count) pay
  one comparison more where a count is changed, nothing where it is
  read as 0.
- The page is freed whole (512 frames) with its last reference, whatever
  size it is given back as, and its frames' marks are cleared.
- `u32` counts: a page split by every copy takes 511 references per
  copy, which a `u16` would overflow at 128 copies. A count that cannot
  take more refuses the split (D1) or the share (`try_share` callers
  copy instead, finding S14).

`is_shared_beyond(phys, own)` answers the one question the split adds:
is a 4 KiB part of a split page shared with another holder? `own` counts
the entries of the faulting table that map the page; the page is shared
when its count is higher. The count is read under the same single lock
as `is_shared`, and `own` (512 reads) is only called when the count is
at most 512; a page with more references than one table can hold is
shared without counting. A hierarchy left alone with a split page writes
it in place.

## D3. What else sees a split page

A split page's small entries are ordinary 4 KiB leaves whose frames are
counted (D1), so:

- **Fork of a split range** shares the table (one reference to the
  table); the first write below copies it and shares each of its entries
  (one more reference each to the page, `private_table` unchanged).
- **Teardown** (`destroy_lower_half`) and **unmapping** (`space::unmap`)
  free each 4 KiB entry; the page goes with the last. A range of a split
  page may now be unmapped in 4 KiB pieces, as any range of 4 KiB pages.
  The emptied table stays (as for any 4 KiB pages unmapped), and
  `space::map_anonymous` maps a 2 MiB piece that still holds such a
  table with 4 KiB pages instead of failing on it.
- **Parking** keeps entry words with their references: unchanged.
- **Snapshots**: capture refers to a part that is shared (one reference
  to the page) or copies its 4 KiB; restore maps a referred part as a
  4 KiB page with one more reference. The records are 4 KiB pages, as
  the format already allows: no format change. A delta file of W3's
  `add-cell-modules`, which stores pages at the size the cell maps them,
  holds 4 KiB for a copy that wrote one byte instead of 2 MiB.
- **Copies into other domains** (`copy_lower_half`) copy each 4 KiB part
  not public, as they copy 4 KiB pages.
- **`PageTable::shares`** asks `is_shared` of each part, which is true
  while the page has more than one reference, even if all are this
  hierarchy's. It answers "shares" for a hierarchy left alone with a
  split page: conservative (a copy into another domain then copies those
  parts), never wrong.

## D4. Memory quotas

Unchanged rule (design D1 of `add-cell-quotas`): resolving a
copy-on-write fault is not metered, since the copy replaces a reference
the cell already held. The split takes the table and the 4 KiB copy
through `KernelFrames` as copies did; nothing is charged twice and
nothing credited twice. A cell giving back a part of a split page through
its meter is credited one frame per part, so its 511 parts and its copy
are credited 512 frames, as the 2 MiB page would have been.

## D5. TLB, both architectures, and what it costs

The large entry is replaced break-before-make with one flush of its
2 MiB address, through the cell's `Tlb` (on a gang, the other CPUs are
held out first, design D7 of `add-parallel-threads`). On x86_64 `invlpg`
of an address in a 2 MiB page drops its translation and the cached
paging structures for it; on AArch64 the flush of the address drops the
block entry. This is the sequence the existing copy into 4 KiB pages
already uses.

A copy that keeps writing a split page is promoted back, decided by the
coordinator: once a copy has made K parts of one split page its own, the
next write copies the rest of the page in one go, into a private 2 MiB
page mapped by one entry again. Without it a copy writing all of a
2 MiB page pays 512 faults, 512 frames and 512 references, and
`cell.fork_touch_*` rises about tenfold (measured below); with it the
copy pays K small faults and one 2 MiB copy, close to the old cost,
while a small write still pays 4 KiB. K = 8, chosen by measurement
(the pull request has the figures for each K tried).

- The count of parts made private lives in bits 52 to 58 of the entry
  above the table that splits the page; both architectures ignore those
  bits in an entry that points to a table, and a table this hierarchy
  owns is the only place it is kept. A table that is parked and unparked
  starts its count again, which only delays a promotion.
- A promotion needs all 512 entries valid with the same flags once
  copy-on-write is resolved (accessed and dirty bits set by the CPU do
  not count), writable, and a free 2 MiB block; otherwise the page stays
  split and the count is marked full, so it is not tried again.
- The parts are checked and copied in one pass (in runs of parts that
  follow each other in memory). The table entry is cleared, the 512
  addresses flushed in one call (`Tlb::flush_pages`, a new default
  method of `rhizo-hal`'s `Tlb` that the kernel's cell TLB implements
  holding a gang's other CPUs out once), then the 2 MiB leaf written
  (break-before-make); the split page's references go back in one call
  (`Frames::free_many`), the private parts and the table one by one.
- A hierarchy left alone with a split page still writes its parts in
  place without copies and is not promoted: what it loses is TLB reach,
  which does not cost memory.

Cost: `cell.fork_touch_*` (a copy writing all 50 MiB of its template)
pays K faults of 4 KiB per 2 MiB page before its 2 MiB copy, and the
promotion's scan and flushes. The other gated counts do not cross this
path except a 4 KiB copy-on-write fault, which pays one match on the
page size and a read of the entry above. Measured figures are in the
pull request.

## D6. Metric

`cell.large_write_bytes` (deterministic): a template of `ballast first 8`
(8 MiB in 2 MiB pages, filled), frozen; a copy spawned from it runs until
it has written one byte of its first page; the memory free before the
spawn minus after, the second time (the first warms the kernel heap up).
It holds the copy's root, the tables made its own on the paths to its
stack and to the page, the splitting table, the stack page and the page
written. Before this change it held 2 MiB more.

The in-kernel test `copy_writing_one_byte_of_a_large_page_takes_one_page`
checks the same against a copy that only reads the page: exactly four
frames more (two tables made its own, the splitting table, the page).
