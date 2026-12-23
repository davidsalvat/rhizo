# Keep executables that cells map

## Why

The read-only pages of an executable kept loaded are public: cells of
different domains share them, and a cell that changes domain needs no copy
of them. The kernel knows them as public only while it keeps the
executable. It stops keeping one in two cases, whether or not live cells
still map it:

- **Memory for cells runs short.** Dropping an executable that cells map
  frees only its tables and writable pages (68 KiB for the test program
  `peers`), as the cells hold the rest. From then on a cell of it that
  changes domain must copy all of it (860 KiB), just when memory is short,
  and is refused with `ENOMEM`.
- **A fifth executable is spawned.** The oldest of the four goes, with no
  shortage at all.

`signals_stay_in_the_domain` failed several times in CI in a way this
explains (issue #420): with memory taken away by hand it fails the same
way, though the failing runs' logs do not show whether an executable had
been dropped. That test has more room since; this is the kernel's part.

## What Changes

- Short of memory, the kernel keeps an executable while cells map more of
  it than its end would free (D1).
- A fifth executable takes the place of the oldest that this rule lets go,
  and of the oldest of all only if there is none (D2).

## Capabilities

### Modified Capabilities

- `cells`: which kept executables give way, and which goes first.

## Impact

- Changed: `kernel/src/cell/image.rs`, `crates/rhizo-cell`
  (`Images::insert`, `Images::pop_spare`), `crates/rhizo-mm`
  (`PageTable::shared_and_own`), in-kernel tests in
  `kernel/src/tests/images.rs`.
- No snapshot format, control protocol, or dependency change.
