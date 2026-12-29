# Take another port when the peer still holds the first

## Why

A new boot with the address of an old one knows none of its card ports, and a
peer that outlived that boot may still have connections from them. A new
connection drawn onto such a port gets an acknowledgement of nothing it sent,
answers it with a reset, and sends its first segment again after 1 s: that
second is the cell's. `keep-recent-ports` keeps the ports of the present boot
from new connections, and left this case open.

## What Changes

- A connection that is still opening and was answered so starts again from
  another card port at once: one round trip, not 1 s.
- Three ports at most for each connection, within its first deadline of 20 s.
- The cell sees one connection: the same local port, the same errors at the
  same times, and one socket in its quota.

## Not in this change

A peer that says nothing, as QEMU's user network does: there is no sign of the
old connection then, and the first segment is sent again as before.

## Impact

- Specs: `networking`.
- Code: `crates/rhizo-net/src/wire.rs`.
