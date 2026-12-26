# Smaller diff saves

## Why

`diff-save` made `rhizo save --since` write only the pages a cell wrote
since its last tracked save. Its file is still larger than Firecracker's
diff snapshot of the same agent. In compare run 51296154062 it is
2.7 MiB at 16 and at 128 MiB of state, against Firecracker's 530 KiB and
1.2 MiB (`docs/comparison.md`, "Where Rhizo loses or ties").

Measured in the kernel's tests: `agent_state` with 8 MiB, saved with
tracking, resumed, sent one request and suspended. The diff is
2,816,423 bytes:

| What | Pages | Bytes | Share |
|---|---|---|---|
| A 2 MiB page of the state, one byte of it written | 1 | 2,097,152 | 74.5% |
| Executable pages of the program (read-only, 4 KiB) | 126 | 516,096 | 18.3% |
| Read-only pages of the program (4 KiB) | 44 | 180,224 | 6.4% |
| Writable 4 KiB pages written (data, stack) | 4 | 16,384 | 0.6% |
| Records (219 of 24 bytes, 5,256) and the rest of the file | — | 6,567 | 0.2% |

So the request's one byte costs 2 MiB, and the program's text and
read-only data, which nothing wrote, cost 696 KiB more. Only 16 KiB of
the file is what the request wrote.

## What Changes

- **A clean 2 MiB page is split on its first write (design D1).** Its
  512 small pages map the same frame: the written one becomes writable
  in place and loses its mark, and the other 511 stay clean. Nothing is
  copied. The page is not mapped whole again until it is written enough
  for `cow-small-pages`'s promotion.
- **Read-only pages are kept unchanged too (D2).** A tracked save also
  marks each page that is not writable, and not a write-or-execute
  page, as unchanged. The mark is a new software bit of the entry,
  `KEPT`, distinct from `CLEAN`, since a write to such a page is still a
  fault for the cell. Every path that changes such a page rewrites its
  entry, which drops the mark (D3).
- **No format version (D4).** The record's clean bit already means
  "unchanged since the tracked save". A version 19 reader that finds it
  on a read-only page restores the page without a mark, which is safe.
- **Expected movement:** the diff of one request falls from 2.7 MiB to
  about 40 KiB. That is 20 KiB of pages written (the four above and
  the state's one 4 KiB page), 730 records of 24 bytes (17.5 KiB, the
  split page's 511 more among them), and the rest of the file.

## Impact

- `crates/rhizo-mm`: the clean fault on a 2 MiB page, the `KEPT` bit in
  `EntryFormat` on both architectures, and the marked walk reporting it.
- `crates/rhizo-snapshot`: `export_tracked` marks read-only pages, and
  `restore_page` maps them with `KEPT`.
- Specs: `snapshots` (two requirements added).
- Metrics: `cell.save_diff_bytes` falls. `cell.track_fault_insns` (small
  pages only) and `cell.crowded_*` (untracked cells) must not move.
