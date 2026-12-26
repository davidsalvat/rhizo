# Say how much output was lost

## Why

When a cell prints faster than the host reads, the kernel keeps 1 MiB of what
it printed and drops the rest without a word (issue #676). The client that
watches the cell sees its output with a hole in it, and then a normal end. On
QEMU with KVM a client got 30,976 KiB of the 262,144 a cell printed.

## What Changes

- The kernel counts what it does not keep, for each cell (D1).
- The control kernel puts a line with the number of bytes in the output, where
  they are missing (D2).

## Capabilities

### Modified Capabilities

- `isolation`: output that is not captured is counted.
- `control-plane`: the line in the output.

## Impact

- No new version of the control protocol: the line is output like any other.
- Clients that expect exactly the bytes a cell printed get one line more when
  some were lost.
- A cell learns nothing of it, as before.
