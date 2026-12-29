# Proposal

## Why

What a cell prints is kept in kernel memory, grown while the kernel can spare
it. The memory for a growth is promised first and taken a moment later, and in
between it counts twice: as promised, and as free memory still to be taken
from. Another cell that prints in that moment is refused for want of memory
that is there, and its output is lost. When several cells print at once on a
machine with little free memory this happens thousands of times.

## What Changes

- A print refused only because of such promises waits for them, 200 us at most
  and once each time the call runs (D1).
- A system call makes the room for all it prints before its first byte (D2),
  so that no print waits, for this or for a balloon report, while it holds the
  sockets' lock.

## Capabilities

### Modified Capabilities

- `isolation`: output waits for memory that is only promised.

## Impact

- `rhizo-abi` (`write` and `writev` to the console), the cell host's captured
  output, and the kernel's count of promised memory.
