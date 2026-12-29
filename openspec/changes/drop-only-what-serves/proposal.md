# Drop loaded programs only for a request they serve

## Why

The kernel keeps programs and published file pages loaded, so that the next
cell starts fast, and lets them go when memory runs short. A request that
memory cannot serve should leave loaded programs as they are, and one it can
serve should drop no more than it lacks.

## What changes

- What a cell asks for past its own memory limit is refused by that limit,
  without asking memory. The error is the one it was.
- Within memory, what is kept loaded is let go only if that serves the
  request, and only as much of it as is missing.
- What the kernel needs beside the limit of a cell that asks for a child or a
  move comes from its reserve, down to a quarter of it, or is refused.
- Pages the kernel's heap keeps idle serve a request before that.
- A mapping over pages of the cell's own (`MAP_FIXED`) that is larger than its
  whole limit is refused with those pages in place.

## Impact

- Specs: `cells`.
- Code: `rhizo-abi` (`count`, `maps`, `pages`), the kernel's `image`,
  `frames`, `memory`, `heap`, `shares`, `changes` and `fault`.
- Design D2 and the requirement on refused moves of `count-inherited-memory`:
  a move refused again and again no longer makes a cell copy once more.
