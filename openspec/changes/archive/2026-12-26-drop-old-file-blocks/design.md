# Design

## D1. A name without the bytes

A page is found by its key, the address of its block's reference count (the
`Arc`) and its length. The cache held a clone of the page for one reason: so
that this address is not given to other bytes while the page is kept. A weak
reference to the same `Arc` (`PageName`) does that and no more:

- the address stays taken while the weak reference lives;
- the 4 KiB, a `Box` of their own, go when the last file or page drops them;
  what stays is the count itself, some 32 bytes;
- a write to a block (`Arc::make_mut`) with a weak reference alive moves the
  data under a new count, even when one file alone holds it. So other bytes
  always have another key, though the data may stay where it was. A key made
  of the data's address would be wrong here, and is not used.

"A file still holds the page", which a full cache asks before it drops one,
is now that the count of holders is above zero.

Rejected: counting the old blocks in some limit. They serve nothing, so
giving them back is better than charging for them.

## D2. What is not done here

Who pays for the frames kept (`count-kept-file-pages`).
