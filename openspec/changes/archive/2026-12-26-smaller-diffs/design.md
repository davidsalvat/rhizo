# Design: smaller diff saves

## Context

The measure is in the proposal. A tracked save (`export_tracked`) marks
a page's record clean only if the page is writable and not a
write-or-execute page. Resume (`restore_page`) maps such a page
read-only with `CLEAN`. Its first write (`resolve_walked` in
`rhizo-mm`'s `cow.rs`) makes it writable in place and drops the mark,
whatever its size. The next capture (`for_each_lower_leaf_marked`)
reports a page still marked as clean, and the diff writes it as a base
record.

Two pull requests, in this order:
- D2 (read-only pages): no change to which writes fault.
- D1 (2 MiB pages).

## D2. Read-only pages kept unchanged (first pull request)

- **The mark.** A tracked save marks the record of every page that is
  not writable and not write-or-execute as unchanged, with the same
  clean bit a writable page gets. Resume maps such a page with its own
  flags plus `KEPT`, a new software bit of the entry:
  - x86_64: bit 52;
  - AArch64: bit 58, the last bit a leaf descriptor reserves for
    software (55 to 57 are `COW`, `WX` and `CLEAN`).

  `PageFlags::KEPT` is bit 7 of `PageFlags`.
- **Why not `CLEAN`.** `CLEAN` means "writable, read-only in the tables
  until its first write". A write to a kept page must still be refused
  to the cell (`SIGSEGV`, or `EFAULT` for the kernel's own writes), so
  `resolve_walked` must not take it for clean.
- **Which save the mark refers to.** `KEPT` is set and cleared exactly
  where `CLEAN` is, so it always means "unchanged since the last tracked
  save this cell can name":
  - set only by `restore_page` of a tracked snapshot whose record is
    clean, as `CLEAN` is;
  - read only by the marked walk of a tracked cell's capture, which
    reports it as clean (`CLEAN` in its flags, without `WRITABLE`), so
    the record's clean bit is set; any other walk ignores it;
  - cleared by every new leaf (`EntryFormat::leaf` is given it only by
    `restore_page`); `with_clean`, used only on the way to a writable
    entry, never meets a kept one, which is never writable;
  - kept, with the rest of the word, by the paths that keep `CLEAN`: a
    fork (tables shared, words unchanged), parking (the same words
    back), and `unshare_tables` (words copied).

  So:
  - **A second tracked save** marks every eligible page again, against
    its own new export id.
  - **A fork of a tracked cell** keeps the marks, and is tracked too
    (`Cell::tracked` is kept by every cell made from it). A marked page
    in it holds what the parent's last tracked save holds.
  - **An ordinary save between two tracked ones** changes no mark and
    no export id: the next diff is still against the last tracked save.
- **Write-or-execute pages are left out.** Faults flip them between
  writing and running (`resolve_write_wx`, `resolve_exec`), and only
  their writes change them. Leaving them out keeps those paths as they
  are. They are rare (Node.js's JIT), and are saved whole.

## D3. How a page that is not writable can change, and what drops the mark

A kept page must not reach a capture with its mark after its bytes or
its frame changed. Each way, from the coordinator's list and the code:

| Way | What happens to the entry | Mark |
|---|---|---|
| `mprotect` to writable, a write, `mprotect` back | `PageTable::protect` writes a new leaf from the flags it is given | dropped at the first `mprotect` |
| `mprotect(PROT_NONE)` | the pages are unmapped (`rhizo-abi`'s `mprotect`); access given back later maps new zeroed frames | none on the new entries |
| `munmap`, then a new mapping at the same address | the entry is removed, then a new leaf is made | none on the new entry |
| A copy-on-write break (a fork shared it) | only a writable page is copy-on-write: made writable by `protect` first, which drops the mark | dropped |
| The write-or-execute flips | not kept (D2) | — |
| A `Lazy` page never touched | the suspend finishes the lazy resume first (`Lazy::finish`), through `restore_page`, which maps it with `KEPT` | kept, and correctly: nothing wrote it |
| The kernel's own writes into cell memory | all go through `rhizo_cell::memory::copy_to`, which checks that the page is writable (`user_phys`); a write fault it raises on a kept page is not resolved (`resolve_walked` returns `false`), so `EFAULT`. The other kernel writes into cell frames (the ELF loader, the initial stack, the page cache, `restore_page`) fill frames before they are mapped, under new entries | no write reaches a kept page |
| Its frame written by someone else | file pages are read-only frames kept by content, and a write to a file makes a new one (`rhizo-abi`'s `pages.rs`); shared file mappings are refused (`ENODEV`); a frame shared with a snapshot is never written | no such write exists |
| `execve` | a new address space: every entry is new | none |
| `mremap` | does not exist today: nothing moves a page to another address. Whoever adds it must drop `CLEAN` and `KEPT` on the pages it moves, because a base page record is found by address: a moved page that kept its mark would be rebuilt from the bytes at its old address, silently | — |
| A 2 MiB page split by `cow-small-pages` | the small entries are written from the large entry's flags (`F::flags`), which never include the marks | dropped |

The hostile tests below check each row.

## D4. No format version

- **The bit is there.** The record's clean bit (`CLEAN_AT`) already says
  "unchanged since the tracked save" for any page. `export_tracked`
  sets it on read-only pages too.
- **A reader without D2.** `restore_page` maps a page with a mark only
  if it is writable and clean. It maps a read-only clean page without
  one. That is safe, and only makes the next diff larger.
- **Files.** Exported files clear the bit (`sealed`), as now. A diff's
  base records for read-only pages are resolved like any other.

## D5. `KEPT` and bit 52 on x86_64

Every reader of bits 52 to 58 of an entry, checked:
- `X86_64::address` masks bits 12 to 51, `flags` reads bits 1, 2, 4, 9,
  10 and 63, `is_leaf` bit 7 and `is_valid` bit 0. None reads bit 52, and
  `with_address` keeps it.
- `cow-small-pages`' copy counts (`COPIES_SHIFT`, bits 52 to 58) are read
  and written only on the entry above a last-level table (`above` in
  `resolve_walked`, `split_large`'s new table entry, `promote`), never
  on a leaf.
- `promote` compares leaf words without their address. A kept entry
  differs from an unmarked one there, but `promote` gives up on any
  entry that is not writable once copy-on-write is resolved, which a
  kept one never is.
- Parking keeps whole words, and `unshare_tables` copies them.
- The hardware ignores bits 52 to 58 of an x86_64 leaf (59 to 62 are
  protection keys, off). AArch64 leaves reserve bits 55 to 58 for
  software.

## D1. A clean 2 MiB page splits on its first write (second pull request)

- **Where.** `resolve_walked`, on a clean page that is not shared and
  is 2 MiB. A table of 512 entries takes its place, each mapping one
  4 KiB frame of the page read-only with `CLEAN`. The entry for the
  written address is writable, with no mark. Nothing is copied.
- **Which cells.** Any tracked cell, with no new field: only a cell
  saved with tracking has clean pages (`Cell::tracked`, kept by fork and
  resume, dropped by an export to a file and a load, which clear the
  marks), and a tracked save exists only to be diffed against. Every
  other cell keeps main's path and pays nothing. A tracked cell that
  writes densely and is never diffed pays the split for nothing: a
  fault per 4 KiB page of a clean 2 MiB page it writes (the split and
  511 clean faults), where main takes about 7,500 instructions for the
  same writes (measure below). Only a tracked save joins the page again
  ("Dense writers: joined at the save").
- **Counting the frames.** The page is counted through its frames from
  then on, with `Frames::split(page)` (the per-frame counts of #433):
  this hierarchy holds one reference per entry, as for a page
  `cow-small-pages` splits. A later write to another of its clean frames
  finds the frame not shared, so it too is made writable in place.
- **The table frame.** It counts against the cell's memory quota, as
  the frames of a growing stack do (`cell_frames`, `may_take`). A cell
  at its limit, or with no frame free, does not split: the page is made
  writable whole, as today. Only its next diff is larger.
- **Several CPUs.** The large entry is replaced break-before-make, as
  `split_large` does:
  1. the entry is cleared;
  2. `tlb.flush_page` runs;
  3. the table entry is written.

  The `tlb` is the fault's `CellTlb` (`kernel/src/cell/fault.rs`). Its
  `flush_page` first runs `Gang::hold_others`. On x86_64 that keeps
  every other CPU of the cell out of its code until the cell's lock is
  released (the shootdown). On AArch64 the invalidation is broadcast
  (`TLB_FLUSH_IS_BROADCAST`). A thread on another CPU that writes the
  page meanwhile faults, waits for the cell's lock, and finds the table.
  - **Test:** two threads of one cell write the same clean 2 MiB page
    at once, both writes are kept, and the diff holds both 4 KiB pages.
- **Dense writers: joined at the save** (the coordinator's decision,
  in place of a count on the fault path, below). A count of clean faults
  cost every clean fault a load and a test, about 8 instructions on
  x86_64 (`cell.track_fault_insns` 342 against main's 334) and 5 on
  AArch64 (281 against 276, whose threshold is 276.42): the path a
  tracked cell runs most. Nothing is counted on a fault: a clean 4 KiB
  page's fault is main's path, and a clean 2 MiB page's adds the `size`
  test. Whether a split page is mapped whole again is decided by the
  next tracked save instead, from what it reads anyway.
  - **Where.** `Snapshot::export_tracked` with an id, in the loop that
    already marks every record clean. Before that loop overwrites a
    record's clean bit, the bit says whether the page was written since
    the cell's last tracked save. No other walk: one pass over the
    records, in address order.
  - **Written since the last tracked save, exactly.** A record of a
    4 KiB page without the clean bit: a page the marked walk of the
    capture reported without `CLEAN` and without `KEPT`. That is a page
    written since the cell's last tracked save, or mapped since (new
    memory, `mmap`, a stack grown), or one whose permissions changed
    since (`mprotect`). A kept page is unwritten. A write-or-execute
    page is never marked clean, so it reads as written, but it never
    joins (below).
  - **The rule.** 512 consecutive records join when they are 4 KiB pages
    covering one 2 MiB-aligned range of addresses, each refers to its
    frame (`REFERS` 1) at `base + i * 4 KiB` for one 2 MiB-aligned
    `base`, all with the same flags, writable and not write-or-execute,
    none in a wipe range (D22 of `add-cell-hierarchy`), and at least `N`
    of them written. The loop keeps the first record of the current run
    and its count of written records; each record costs a few
    comparisons with the previous one. A record at a 2 MiB-aligned
    address on a 2 MiB-aligned frame always starts a new run, even when
    it also continues the last one (the next 2 MiB of addresses on the
    next 2 MiB of frames, as an allocator hands out neighbours); a record
    inside a run is never aligned. Without that, only the first of a
    stretch of neighbouring dense pages joined (host test
    `neighbours_join_each`: three neighbours, each dense, all join; only
    the second dense, only it joins).
  - **What a join is.** The run's first record gets bit 1 of its
    `CLEAN_AT` byte (`JOINED`, in memory only, as the clean bit: a file
    has 0 there), and none of its records is marked clean. `restore_page`
    of a record in a joined run maps the 2 MiB page whole, writable and
    unmarked, on the same frames, if none of them is shared
    (`Frames::is_shared_run`) and the frames adopt it as one page;
    otherwise each record is restored as now (writable, unmarked). A
    lazy resume does the same at the first touch of any address of the
    run.
  - **Memory.** A join takes no frame and no 2 MiB block: the frames are
    the page's already, in order, and held by the snapshot. It never
    copies, so there is nothing to do after the cell runs again. The
    table of the 4 KiB pages is not made at all: one frame less than
    restoring them one by one. Nothing reserved is taken (`COPIES_FULL`
    tables do not exist in a snapshot; the wipe ranges are checked
    directly).
  - **The next save** sees a 2 MiB page writable and unmarked: written.
    Its diff holds the whole page, as a dense writer's diff does anyway.
    That save marks it clean, and the first write after it splits it as
    above. A page written densely therefore alternates between a period
    with no faults (joined) and one with a fault per 4 KiB page it
    writes; a page written sparsely stays in 4 KiB pages.
  - **No churn.** A page written in one place per save never has `N`
    written records, so it never joins, and it never splits again after
    the first time: its diffs stay 4 KiB. **Test (kernel):** a cell
    writing one word of a 2 MiB page between tracked saves, for several
    saves: the page stays in 4 KiB pages and every diff holds one page.
  - **The pause.** A join costs the save a few comparisons per record
    and one byte; the restore maps one entry for 512. So no bound on the
    joins of one save is needed: the save's pause does not grow with
    them. Measured: `cell.suspend_insns`, `cell.save_diff_us` and
    `cell.save_diff_bytes` before and after.
  - **What a cell running densely pays.** Between two saves, a cell that
    writes a whole clean 2 MiB page takes 512 faults (one split, 511
    clean faults), where the count on the fault path joined at the 32nd.
    In the study below, a cell writing all 512 pages before each save
    runs in 0.54 times never's time when the page joins every second
    save.
  - **What a resume that joins nothing pays: no test.** The lazy
    resume's table of pending pages holds a byte per page: done,
    pending, or pending in a joined run. The runs are marked once, when
    the snapshot starts to give its frames back, and only a tracked
    snapshot has any. A fault tells a joined page apart where it already
    tells a pending page from a done one. A test of "tracked and gives"
    on each restore cost `cell.resume_insns` 38 instructions on x86_64
    (2,659 against 2,621) and 14 on AArch64: a lazy resume restores some
    pages before its cell runs.
  - **A joined run that cannot come back whole** goes back to plain
    pending: each of its pages is restored one by one from then on, as
    if the save had not joined it, and pays the check once. That happens
    when a frame of the run is shared by the time of the resume (a fork
    or a volume took one), a table frame is short, or the frames are
    refused as one page. A 2 MiB block is never needed: the frames are
    the page's already. **Tests:** in the kernel,
    `a_joined_run_refused_comes_back_page_by_page` shares a frame of the
    run before the resume. Lazily, the first fault in a page of the run
    (a JOINS page, before its run is back) finds the run refused, and
    the page is restored alone; eagerly, the resume does the same. The
    page is still in 4 KiB pages at the next save, and the cell reads
    back every page. The lazy fault in a JOINS page that brings the run
    back whole is in `dense_pages_join_at_the_next_tracked_save`. On the
    host, `a_run_refused_comes_back_page_by_page` covers the frames
    refused as one page and no frame for a table: nothing is mapped and
    every record stays to restore.
  - **Choosing `N`: 256, measured.** `copies rounds K` (temporary
    benchmark code, not kept) maps 4 MiB, fills it, and then writes the
    first `K` 4 KiB pages of its first 2 MiB page before each of 6
    tracked saves; "once" writes all 512 before the second save and
    nothing after it. Each save is resumed eagerly. Release kernels
    under QEMU with `-icount` give the times in emulated time, which
    follows instruction counts, not wall time. Each entry is the sum over
    saves 2 to 7: diff KiB / the cell's run between saves, µs / eager
    resume, µs. `never` is `N` above 512. These figures were taken
    before the fix of neighbouring runs (an aligned record starts a
    run): where the second 2 MiB page lay on the frames after the first,
    it stayed in 4 KiB pages from the first save on, in every column but
    `never`. It is written only before the first save, so the diff KiB
    and the cell's run do not change; each column but `never` would
    resume one 2 MiB page more whole, the same for every `N`, so the
    choice between `N` stands and `never` is if anything flattered. The `N` at 32, 128, 256 and
    never runs come from one tree (main at d086ddf, #593); the `K`
    127 and 255 runs and the "once" runs at 128, 256 and never come from
    main at b8f59db: the resume column moved
    by 80 µs on x86_64 and 52 µs on AArch64 between the two.

    | K written | N 32 | N 128 | N 256 | N never |
    |---|---|---|---|---|
    | 32 (x86_64) | 6576 / 72 / 416 | 852 / 98 / 3311 | 852 / 99 / 3311 | 852 / 98 / 3311 |
    | 32 (AArch64) | 6572 / 53 / 520 | 848 / 74 / 4178 | 848 / 74 / 4178 | 848 / 74 / 4178 |
    | 64 (x86_64) | 6960 / 107 / 416 | 1620 / 165 / 3311 | 1620 / 165 / 3311 | 1620 / 165 / 3311 |
    | 64 (AArch64) | 6956 / 82 / 520 | 1616 / 130 / 4178 | 1616 / 129 / 4178 | 1616 / 129 / 4178 |
    | 127 (x86_64) |  | 3132 / 296 / 3391 | 3132 / 296 / 3391 | 3132 / 296 / 3391 |
    | 127 (AArch64) |  | 3128 / 239 / 4230 | 3128 / 239 / 4230 | 3128 / 239 / 4230 |
    | 128 (x86_64) | 7728 / 176 / 416 | 7728 / 176 / 412 | 3156 / 298 / 3391 | 3156 / 297 / 3391 |
    | 128 (AArch64) | 7724 / 141 / 520 | 7724 / 141 / 520 | 3152 / 241 / 4230 | 3152 / 241 / 4230 |
    | 255 (x86_64) |  | 9252 / 313 / 412 | 6204 / 561 / 3391 | 6204 / 561 / 3391 |
    | 255 (AArch64) |  | 9248 / 259 / 520 | 6200 / 462 / 4230 | 6200 / 462 / 4230 |
    | 256 (x86_64) | 9264 / 316 / 416 | 9264 / 314 / 412 | 9264 / 314 / 412 | 6228 / 563 / 3391 |
    | 256 (AArch64) | 9260 / 260 / 520 | 9260 / 260 / 520 | 9260 / 260 / 520 | 6224 / 464 / 4230 |
    | 384 (x86_64) | 10800 / 455 / 416 | 10800 / 455 / 416 | 10800 / 455 / 416 | 9300 / 834 / 3311 |
    | 384 (AArch64) | 10796 / 378 / 520 | 10796 / 378 / 520 | 10796 / 378 / 520 | 9296 / 687 / 4178 |
    | 512 (x86_64) | 12336 / 595 / 416 | 12336 / 595 / 416 | 12336 / 595 / 416 | 12372 / 1101 / 3311 |
    | 512 (AArch64) | 12332 / 497 / 520 | 12332 / 497 / 520 | 12332 / 497 / 520 | 12368 / 910 / 4178 |
    | once, then idle (x86_64) | 4120 / 197 / 195 | 4120 / 196 / 195 | 4120 / 196 / 195 | 2132 / 196 / 3391 |
    | once, then idle (AArch64) | 4116 / 163 / 222 | 4116 / 163 / 223 | 4116 / 163 / 223 | 2128 / 163 / 4230 |

    - **Below `N`**, nothing joins, and every `N` gives the same row as
      never.
    - **At `N` and above**, the page joins at every second save. Its
      diffs alternate between the `K` pages and the whole 2 MiB. The
      cell runs in about 0.55 times the time, because it faults
      only every other period. The eager resume is about 8 times
      faster: one entry, not 512.
    - **`N` = 128 against 256** is not within noise. At `K` = 128 to
      255, 128 joins and 256 does not, and 128 writes 2.4 times
      (`K` = 128) and 1.5 times (`K` = 255) the bytes of 256. 256 is
      the value that writes fewer bytes in the sparse case. That is the
      rule given for a tie, and it holds here outright.
    - **`N` = 32** doubles to octuples the bytes of every writer of 32
      to 255 pages: rejected.
    - **The worst case is `K` = `N`.** At 256, a writer of half the
      page writes 1.49 times the bytes of never (9,264 KiB against
      6,228 on x86_64), for 0.56 times the cell's time and 0.12 times
      the resume. **Accepted, by the coordinator's decision:** the cell's
      own time (0.56) and its resume weigh more than the bytes of the
      diff, and the excess is bounded. It applies only in this band,
      and it shrinks to nothing as `K` approaches 512.
    - **Written densely once, then idle.** The joined page is written
      once more whole: one 2 MiB diff more than never, at the next save
      (the page comes back unmarked). After that, its diffs hold 1 KiB
      where never's hold 13 KiB, the records of 512 clean pages.

  The fault-path count it replaces, kept for the record:
- **Dense writers: a bound (replaced).** Without one, a cell that writes the whole
  2 MiB takes 512 faults instead of one, and stays on small pages. So:
  - the clean faults in a split page are counted in the table entry
    above it, as `cow-small-pages` counts copies;
  - at the `N`th, the page is mapped whole again, writable and
    unmarked. Its frames are still its own and in order, so this needs
    no copy:
    1. the table entry is cleared and the cell's translations flushed
       (one flush, below);
    2. the large entry is written;
    3. the table frame and its charge are given back.

    No count changes: with #433's per-frame counts, a page split and
    held alone, one reference to each frame, is counted exactly as the
    same page held whole.

    If any entry no longer maps its own frame (a fork shared the table
    since), the rest of the clean entries are made writable in place
    instead.

- **The two counts share bits.** The clean faults and `cow-small-pages`'
  copies are both counted in bits 52 to 58 of the entry above, so either
  count can be read as the other: a fork between the first clean fault
  and the `N`th, then copies, add to the same count. The count therefore
  only says when to look. Mapping whole again is decided by a check of
  the table itself, whatever the count says:
  - the first entry is valid and maps a frame aligned to 2 MiB, `page`;
  - each of the 512 entries, as a word, equals the first plus
    `i * 4 KiB` once both are normalized (below): it maps frame
    `page + i * 4 KiB` in order, with the same permissions and marks;
  - no frame of the page is shared: one query of the frames over the
    run (`Frames::is_shared_run(page, 512)`, one lock and one pass over
    the counts) in place of 512 calls of `is_shared`;
  - the table itself is this hierarchy's own: the entry above it is
    writable and the table frame is not shared. A table that a fork
    shares is not this hierarchy's to change, even if every frame in it
    counts 1.

  If any of these fails, nothing is mapped whole. The fault resolves as
  it would below `N`, and the count is set to full (`COPIES_FULL`), so
  the table is never checked again. A table a copy was made in has an
  entry that maps a frame of another page, so it fails the first check.
  `promote` keeps its own checks, so a count of clean faults read as
  copies can only make it try and give up, never map wrong memory.
  - **Hostile test (host, `rhizo-mm`):**
    1. clean-fault a split page once;
    2. fork;
    3. write in the child and in the parent, so each copies;
    4. take clean faults past `N`.

    Neither hierarchy's mapping ever changes frame for an address it
    did not write, each reads its own bytes, and every frame goes back
    at the end. The same test in the kernel then saves both as diffs and
    compares them rebuilt.

- **The word compare.** Each entry is compared as one word, not
  through its flags (which cost about 100 instructions an entry in the
  draft measured first). A clean entry reads as the writable entry it stands
  for, and the bits the hardware writes are dropped:
  `norm(e) = (if is_clean(e) { with_clean(with_leaf_writable(e, true),
  false) } else { e }) & !hardware_bits`. The check is `norm(first)`
  writable, and `norm(e) == norm(first) + i * 4 KiB` for every `i`.
  - **What is ignored, and only that.**
    - Whether a page the cell may write was written yet: a clean entry
      (read-only with `CLEAN`) and a writable one compare equal. The
      joined page is writable and unmarked either way.
    - The bits the hardware writes on its own
      (`EntryFormat::hardware_bits`, new): on x86_64 accessed (bit 5)
      and dirty (bit 6), which the CPU sets in some entries of a run
      and not others; on AArch64 none, since the kernel enables no
      hardware update of the access flag or of dirty state
      (`TCR_EL1.HA` and `HD` clear): `leaf` sets the access flag, and
      only the kernel writes `AP[2]`.
  - **What it cannot join.** Every other bit is compared: the address,
    user, no-execute, device, write-or-execute, `KEPT`, the
    copy-on-write mark and the memory attributes. A read-only entry
    without `CLEAN` (a page the cell made read-only, `mprotect`) is not
    normalized, so it stays read-only and differs from a writable first
    entry in the writable bit: it is never made writable by a join. An
    entry with the copy-on-write mark, kept, or of other permissions or
    attributes, differs in a compared bit. Tracking state is in
    `CLEAN` and `KEPT` alone: `CLEAN` only stands for writable, and a
    kept entry is never joined.
  - **What dirty means for the joined entry.** In Rhizo a page's
    "changed since the save" is the absence of `CLEAN`, never the
    hardware dirty bit, which nothing reads. The joined entry is
    written without `CLEAN`, so the next diff writes the whole 2 MiB
    page: a written page never looks clean. Its hardware dirty bit
    starts clear and is set by the next write, as for any new entry.
  - **Property test (host, `rhizo-mm`).** On random tables, the word
    compare agrees with the check entry by entry (`F::flags`,
    `F::is_clean`, address in order), on both formats, near misses
    included: one bit flipped in one entry, one frame off, one entry
    copy-on-write, kept, read-only without `CLEAN`, or with accessed or
    dirty set.
- **The flushes stay one page at a time.** Mapping whole again flushes
  the 512 small translations as `promote` does (`flush_pages`). A
  single flush of the cell's address-space tag saved only about 4,000
  instructions a page in the optimized measure, so it is left out: less
  code.
- **What decides `N`.** Not main's time for the writes alone: a dense
  page that does not split is copied whole by the next save, so the bar
  is a full cycle, from the resume to the end of the next diff save.
  Two cells are measured, each on main and with D1, on both
  architectures:
  - a dense writer: 8 MiB (four 2 MiB pages), every 4 KiB page written
    in order after a tracked resume;
  - a sparse writer: one word in each 2 MiB page.

  Sparse writers touching 1, 2, 8, 32 and 64 pages of each 2 MiB page
  are measured too. `N` is the number of pages a writer may touch in a
  2 MiB page and still get a small diff, so `N` is the largest power of
  two whose dense cycle is within 5 % of main's (a result within 0.5
  points of the bar counts as over it), on the shipped profile (fat LTO,
  one codegen unit), on both architectures; if they differ, the smaller.
  The dense writer's pause (resume to the end of its writes) at that `N`
  is stated beside it, in instructions and as a multiple of main's: it
  is what the cell feels, a trade made on purpose.

  Measures run on an optimized kernel. `xtask test` builds the dev
  profile, where `rhizo-mm` runs at opt-level 0 (only `rhizo-core`,
  `rhizo-snapshot`, `rhizo-fs` and the kernel have levels of their
  own): a first draft measured there showed costs five to ten times
  too high.
- **Counts that must not move.** Cells that are not tracked never meet a
  clean page, so `cell.cow_fault_insns`, `cell.suspend_insns`,
  `cell.resume_insns` and `cell.crowded_*` stay within their
  thresholds; the D1 pull request shows them before and after.

- **`N` = 32.** From the measure below: the largest power of two
  within the bar on both architectures (64 is over it on x86_64, and
  within 0.5 points of it on AArch64, which counts as over).
  - **The trade, stated.** A dense writer pauses about 4.7 times as long
    as on main on x86_64 (142,588 instructions against 30,083, from the
    resume to the end of its writes over 8 MiB) and 5.5 times on
    AArch64 (about 136,000 against 24,900). In return, a writer
    touching fewer than 32 of the 512 pages of a 2 MiB page gets a diff
    of what it wrote, and its cycle takes less than half of main's.

### The measure of `N`

- **Setup.** A draft of D1 on main with #433, with the word compare and
  the one frames query, `N` set at run time (0 is main's path, in the
  same kernel), measured in the kernel under QEMU `-icount` (one
  instruction a nanosecond; AArch64's counter ticks once every 16, so
  its figures are ticks). The kernel was built as the shipped one is:
  `opt-level` 3, fat LTO, one codegen unit, no debug assertions or
  overflow checks (the dev profile was changed for the measure only).
  Every column is the same kernel image, built from the draft's own
  worktree into its own target folder, so each measured the draft's
  code (its `d1` result lines exist only there). Medians of 3 runs,
  which agree to the instruction.
- **The cells.** `ballast` with 8 MiB (four 2 MiB pages), saved with
  tracking and resumed eagerly. The dense writer then writes every
  4 KiB page in order; the sparse ones touch 1, 2, 8, 32 or 64 pages of
  each 2 MiB page. The cycle runs from the resume to the end of the next
  diff save, the pause from the resume to the end of the writes.
- **x86_64** (cycle in millions of instructions, its change against
  main, diff size; the pause in instructions):

  | `N` | dense (pause) | 1 page | 2 pages | 8 pages | 32 pages | 64 pages |
  |---|---|---|---|---|---|---|
  | main | 3.048 (30,083) | 3.024, 8.39 MB | 3.024 | 3.024 | 3.026 | 3.029 |
  | 16 | 3.130, +2.7 % (111,738) | 1.244, −58.9 %, 71 KB | 1.252, 87 KB | 1.304, 185 KB | 3.108, +2.7 % | 3.111, +2.7 % |
  | 32 | 3.161, +3.7 % (142,588) | 1.244 | 1.252 | 1.304 | 3.139, +3.7 % | 3.142, +3.7 % |
  | 64 | 3.223, **+5.7 %** (204,668) | 1.244 | 1.252 | 1.304 | 1.512, −50.0 %, 578 KB | 3.204, +5.8 % |

- **AArch64** (cycle in thousands of ticks of 16 instructions; the pause
  in ticks):

  | `N` | dense (pause) | 1 page | 2 pages | 8 pages | 32 pages | 64 pages |
  |---|---|---|---|---|---|---|
  | main | 222 (1,556) | 221, 8.39 MB | 221 | 221 | 221 | 221 |
  | 16 | 228, +2.4 % (6,855) | 91, −59.0 %, 66 KB | 91, 83 KB | 95, 181 KB | 226, +2.4 % | 227, +2.4 % |
  | 32 | 229, +3.1 % (8,509) | 91 | 91 | 95 | 228, +3.2 % | 228, +3.2 % |
  | 64 | 233, **+4.6 %** (11,837) | 91 | 91 | 95 | 109, −50.6 %, 574 KB | 232, +4.7 % |

- **Reading it.** A writer touching at least `N` pages of a 2 MiB page
  joins it back and gets main's diff, having paid the split and `N − 1`
  faults: that is the dense column's cost. The sparse gain is not flat
  in `N`: each doubling admits a writer twice as dense. Of the dense
  cost at `N` = 32 on x86_64, about 3,200 instructions a page are the
  split, about 10,300 the join (2,700 of them its 512 one-page flushes),
  and about 485 each clean fault.
- **Before the word compare and the frames query** the join cost about
  30,000 instructions (512 calls of `is_shared`, and each entry checked
  through its flags), and the dense cycle at `N` = 16 was +5.3 % on
  x86_64.
- **Cost on other paths.** A small clean page takes one more comparison
  (`size`) on the path `cell.track_fault_insns` counts. That metric
  keeps its threshold.

## Tests

- **Host (`rhizo-mm`).**
  - D2:
    - `KEPT` round-trips through `leaf` and the marked walk on both
      formats, and `flags` does not report it;
    - a write fault on a kept page is not resolved;
    - `protect` drops `KEPT`.
  - D1:
    - a clean 2 MiB page written once becomes a table of 512, one
      writable and 511 clean, with no copy and the frame's count split;
    - a second write to another of its frames is in place;
    - with no frame for the table, the page is made writable whole;
    - the `N`th clean fault maps the page whole again.
    - the word compare agrees with the check entry by entry on random
      tables of both formats, near misses included (property test);
    - `Frames::is_shared_run` agrees with `is_shared` frame by frame;
    - the hostile fork test above.
- **Host (`rhizo-snapshot`).** `export_tracked` marks read-only pages and
  not write-or-execute ones; `restore_page` maps them with `KEPT`, and
  a capture reports them clean.
- **In the kernel (`snapshots` area), hostile.** A cell saved with
  tracking does one of the following, then is suspended and saved as a
  diff. Each time, the diff rebuilt against the base gives exactly the
  cell's memory: every page compared with a whole save of the same
  snapshot.
  - `mprotect` writable, a write, `mprotect` back;
  - `mprotect(PROT_NONE)` and back;
  - `munmap` and a new mapping at the same address, with other bytes;
  - a fork, then a write by the child and by the parent;
  - a write-or-execute page written and run;
  - a lazy resume that never touches a read-only page;
  - a file written while one of its pages is mapped read-only;
  - the kernel asked to write into a kept page (`read` into it):
    `EFAULT`, the page unchanged;
  - a second tracked save, a fork of a tracked cell, and an ordinary
    save between two tracked ones;
  - (D1) two threads writing the same clean 2 MiB page.
- **The measure.** The proposal's breakdown, taken again after each
  pull request. `cell.save_diff_bytes` gets its new baseline, and
  `cell.track_fault_insns` and `cell.crowded_*` stay within their
  thresholds.
