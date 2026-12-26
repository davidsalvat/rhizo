# Proposal

## Why

A virtio device hands buffers back by writing their descriptor numbers in
the used ring. The disk driver checks that the number names a request in
flight; the network card, the control channel (vsock) and the balloon
drivers do not. They cut the number to the queue's size and take whatever
descriptor that names. A device that errs, or a VMM made to err, can so
have a transmit buffer freed while it still reads it: the next frame,
perhaps another cell's, is written over the one being sent, and its bytes
leave in the first one's place. A report of free memory can count as
answered by an entry that names something else, and the memory is handed
out while the device may still discard it.

## What Changes

- The virtqueue keeps which buffers it offered and has not got back. Only
  one of those can come back, on every device, by one check. The card, the
  control channel and the balloon pass over any other entry; the disk is
  given up, as before.
- The disk driver's own copy of the check goes.

### Out of scope

- A device that writes outside the buffers it was given, or wrong bytes
  into them: without an IOMMU the kernel cannot see it.
- A receive buffer named twice. The driver gives it back to the device as
  soon as it read it, so the second entry names a buffer the device holds;
  it reads bytes the device itself put there.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `isolation`: devices hand back only what they were given.

## Impact

- `crates/rhizo-virtio`: `Queue` and its four users. One field more, one
  fewer in the card. A few instructions per frame.
