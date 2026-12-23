# Design: smaller diff saves

## Context

The measure is in the proposal. A tracked save (`export_tracked`) marks
a page's record clean only if it is writable and not a write-or-execute
page. Resume (`restore_page`) maps such a page read-only with `CLEAN`.
Its first write (`resolve_walked` in `rhizo-mm`'s `cow.rs`) makes it
writable in place and drops the mark, whatever its size. The next
capture (`for_each_lower_leaf_marked`) reports a page that is still
marked as clean, and the diff writes it as a base record.

## D1. A clean 2 MiB page splits on its first write

- **Where.** `resolve_walked`, on a clean page that is not shared and
  is 2 MiB. A table of 512 entries takes its place, each mapping one
  4 KiB frame of the page read-only with `CLEAN`. The entry for the
  written address is made writable in place, with no mark. This is
  break-before-make, as `split_large` does. Nothing is copied.
- **Counting.** The page is counted through its frames from then on,
  with `Frames::split(page, ENTRIES - 1)`: this hierarchy holds one
  reference per entry, as for a page `cow-small-pages` splits. A later
  write to another of its clean frames finds the frame held by this
  table alone (`own_in_table` = references), so it too is made writable
  in place.
- **Short of a frame for the table, or a count that cannot split.** The
  page is made writable whole, as today. Only the diff is larger.
- **Promotion.** The copy count of the table above (`with_copies`) stays
  0, because no page is copied. A split page that is written all over
  stays split. Mapping it whole again is not part of this change.
- **What the snapshot holds.** The next capture finds 512 small pages:
  the clean ones referred to read-only, and the written ones referred to
  or copied as any small page is. A diff writes the written ones and
  511 or fewer base records. The host's rebuild resolves a small base
  record inside a base's 2 MiB page already (`Base::read` copies by
  address range).
- **Cost.** The first write to a clean 2 MiB page takes one more frame
  (the table) and 512 entry writes. A small clean page takes one more
  comparison (`size`), on the path `cell.track_fault_insns` counts. That
  is to be checked against its baseline. It must not move beyond its
  threshold.

## D2. Read-only pages kept unchanged

- **The mark.** A tracked save marks every page that is not writable
  and not write-or-execute as unchanged: the record's clean bit, as for
  a writable page. Resume maps it with its own flags plus `KEPT`, a new
  software bit of the entry:
  - x86_64: bit 52;
  - AArch64: bit 58, the last one reserved for software in a leaf
    descriptor (55 to 57 are `COW`, `WX` and `CLEAN`).

  `PageFlags::KEPT` is bit 7 of `PageFlags`.
- **Why not `CLEAN`.** `CLEAN` means "writable, read-only until its
  first write". A write to a kept page must still be a fault the cell
  gets (`SIGSEGV`), so `resolve_walked` must not treat it as clean.
- **The marked walk.** It reports `KEPT` as clean too (`CLEAN` in its
  flags, without `WRITABLE`), so the capture sets the record's clean
  bit. It only looks at marks for a tracked cell, as today.
- **Write-or-execute pages are left out.** They flip between writing
  and running by faults (`resolve_write_wx`, `resolve_exec`), and only
  their writes change them. Leaving them out keeps those paths as they
  are. They are rare (Node.js's JIT), and are saved whole.

## D3. How a page that is not writable can change, and what drops the mark

A kept page must not reach a capture with its mark after its bytes, or
the frame it maps, changed. Each way, from the coordinator's list and
the code:

| Way | What happens to the entry | Mark |
|---|---|---|
| `mprotect` to writable, a write, `mprotect` back | `PageTable::protect` writes a new leaf from the flags it is given | dropped at the first `mprotect` |
| `munmap`, then a new mapping at the same address | the entry is removed, then a new leaf is made | none on the new entry |
| A copy-on-write break (a fork shared it) | `resolve_walked` writes `with_clean(.., false)` with a new frame; `KEPT` is cleared there too | dropped |
| The write-or-execute flips | not kept (D2) | — |
| A `Lazy` page never touched | the suspend finishes the lazy resume first (`Lazy::finish`), through `restore_page`, which maps it with `KEPT` | kept, and correctly: nothing wrote it |
| Its frame written by someone else | file pages are kept by content in read-only frames, and a write to a file makes a new one (`rhizo-abi`'s `pages.rs`); shared file mappings are refused (`ENODEV`) | no such write exists |
| A 2 MiB page split by D1 or by `cow-small-pages` | the small entries are written from the large entry's flags without marks, except D1's clean ones | dropped, except D1 |

So `with_clean(entry, false)` clears `KEPT` as well, and every other
path already writes a new leaf. The hostile tests below check each row.

## D4. No format version

- **The bit is there.** The record's clean bit (`CLEAN_AT`) already says
  "unchanged since the tracked save" for any page. `export_tracked`
  sets it on read-only pages too.
- **A version 19 reader.** `restore_page` maps a page with a mark only
  if it is writable and clean. It maps a read-only clean page without
  one. That is safe, and only makes the next diff larger.
- **Files.** Exported files clear the bit (`as_file`), as now. A diff's
  base records for read-only pages are resolved like any other.

## Tests

- **Host (`rhizo-mm`).**
  - A clean 2 MiB page written once becomes a table of 512, one
    writable, 511 clean, with no copy and the frame's count split.
  - A second write to another of its frames is in place.
  - With no frame for the table, the page is made writable whole.
  - A kept page written faults (not resolved), and `protect` drops
    `KEPT`.
  - `KEPT` round-trips through `leaf`, `flags` and the marked walk on
    both formats.
- **Host (`rhizo-snapshot`).** `export_tracked` marks read-only pages and
  not write-or-execute ones, and `restore_page` maps them with `KEPT`.
- **In the kernel (`snapshots` area), hostile.** A cell, saved with
  tracking, does one of these, is suspended and saved as a diff. The
  diff rebuilt against the base must give exactly its memory (every
  page compared with a whole save of the same snapshot):
  - `mprotect` writable, a write, `mprotect` back;
  - `munmap` and a new mapping at the same address, with other bytes;
  - a fork, then a write by the child and by the parent;
  - a write-or-execute page written and run;
  - a lazy resume that never touches a read-only page;
  - a file written while one of its pages is mapped read-only.
- **The measure.** The proposal's breakdown, taken again: the diff of one
  request falls to tens of KiB. `cell.save_diff_bytes` gets its new
  baseline, and `cell.track_fault_insns` and `cell.crowded_*` stay
  within their thresholds.

## Open

- The `KEPT` bit numbers: x86_64 bit 52 is in the range that
  `cow-small-pages` uses for copy counts, but only in table entries
  (PDEs pointing to tables), never in leaves. To be checked against
  every reader of leaf bits 52 to 58.
