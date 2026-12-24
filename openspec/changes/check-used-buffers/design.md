# Design

## D1. The set lives in the queue

`Queue::in_flight` is a bit per first descriptor (queues have at most 64
entries). `offer` sets it; `take_entry` reads the used entry after the
index, clears the bit it names and answers `None` for an entry whose bit is
not set or whose number is out of range. No driver sees a number that was
not checked. The card's own set of free transmit buffers was the same set
upside down, and goes.

## D2. Pass over, or give the device up

The card, the control channel and the balloon pass over an unknown entry.
Nothing is freed and nothing is read, which is what the check is for. The
buffer the device meant, if it meant one, stays with it: a card that does
it always runs out of buffers and stops, and a report is given up after its
time. The disk is given up at the first such entry, as `rhizo-virtio`
already did, since a request must end one way or the other.

Giving the card up at once lost: it needs a state and a path for its
sockets that nothing else uses, and gains nothing over the buffers staying
with the device.
