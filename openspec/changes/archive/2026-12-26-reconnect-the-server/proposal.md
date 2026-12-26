# Connect again when the connection to the kernel ends

## Why

`rhizo up`'s background server talks to the kernel over one vsock
connection (issue #669).

- **After that connection ends, nobody can reach the VM.** The kernel ends it
  by itself when more than 4 MiB wait for the server. Cells can no longer cause
  that (`keep-room-for-the-operator`), but replies the server does not read in
  time can, and so can an error on the way. The server never notices and never
  connects again: requests in flight wait for ever, later ones fail, and the
  cells run on without an operator.
- **Audit records are lost and the log does not say so.** Those that waited
  in the kernel's queue go with the connection.
- **The server's own queue has no bound.** With a slow disk it takes memory
  without limit, while the kernel believes its records are safe, so its rule
  "no record, no save" never applies.

## What Changes

- The server notices the end, answers every request in flight with an error,
  connects again with the kernel's secret, and sends no request again by
  itself (D1).
- The audit log says that the server connected again, after which record, and
  between which two records some are missing (D3).
- The server's queue holds 16 messages. When it is full the server stops
  reading, and the thread that empties it never waits for the kernel (D2).

## Capabilities

### Modified Capabilities

- `control-plane`: what happens when the vsock connection ends; the bound of
  the server's queue.

## Impact

- No new version of the control protocol, and no change to its frames.
- A client gets an error where it waited for ever. A client that watches a
  cell gets one too, as some of the output may be lost, and has to attach
  again.
- With a disk that stands still the server reads nothing, as when it stops.
  The kernel then refuses saves, drops what does not fit in its ring and counts
  it.
