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
- **Counting the frames.** The page is counted through its frames from
  then on, with `Frames::split(page, ENTRIES - 1)`: this hierarchy holds
  one reference per entry, as for a page `cow-small-pages` splits. A
  later write to another of its clean frames finds the frame held by
  this table alone (`own_in_table` = references), so it too is made
  writable in place.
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
- **Dense writers: a bound.** Without one, a cell that writes the whole
  2 MiB takes 512 faults instead of one, and stays on small pages. So:
  - the clean faults in a split page are counted in the table entry
    above it, as `cow-small-pages` counts copies;
  - at the `N`th, the page is mapped whole again, writable and
    unmarked. Its frames are still its own and in order, so this needs
    no copy:
    1. the table entry is cleared and the 512 translations flushed;
    2. the large entry is written;
    3. 511 references are dropped (`Frames::free_many`);
    4. the table frame and its charge are given back.

    If any entry no longer maps its own frame (a fork shared the table
    since), the rest of the clean entries are made writable in place
    instead.

- **The two counts share bits.** The clean faults and `cow-small-pages`'
  copies are both counted in bits 52 to 58 of the entry above, so either
  count can be read as the other: a fork between the first clean fault
  and the `N`th, then copies, add to the same count. The count therefore
  only says when to look. Mapping whole again is decided by a check of
  the table itself, whatever the count says:
  - each of the 512 entries maps frame `page + i * 4 KiB` of the page the
    first entry belongs to, in order;
  - each is valid, and writable or clean, with the same flags otherwise;
  - the page is held by this table alone: its count of references
    (`is_shared_beyond`) is 512, all of them this table's entries
    (`own_in_table`);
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

  `N` is chosen from a measure before the D1 code leaves draft, not by
  feel. Two cells are measured, each on main and with D1, in time and
  in retired instructions, on both architectures:
  - one that writes 8 MiB in order after a tracked resume;
  - one that writes one byte in each 2 MiB page.

  `N` is the smallest count at which the dense writer is within the
  noise of main, provided the sparse writer's diff stays small. The
  table of that measure goes in this design.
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
