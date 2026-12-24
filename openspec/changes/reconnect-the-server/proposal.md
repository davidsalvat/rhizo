# Connect again when the connection to the kernel ends

## Why

`rhizo up`'s background server talks to the kernel over one vsock
connection (issue #669).

- **After that connection ends, nobody can reach the VM.** The kernel ends
  it by itself when more than 4 MiB wait for the server. The server never
  notices and never connects again: requests in flight wait for ever, later
  ones fail, and the cells run on without an operator. What cells print goes
  through that queue, so cells can fill it.
- **Audit records are lost and the log does not say so.** Those that waited
  in the kernel's queue go with the connection.
- **The server's own queue has no bound.** With a slow disk it takes memory
  without limit, while the kernel believes its records are safe, so its rule
  "no record, no save" never applies.

## What Changes

- The server notices the end, answers every request in flight with an error,
  connects again with the kernel's secret, and sends no request again by
  itself (D1).
- Until the host connects again, the kernel keeps its audit records and the
  output of cells where they are, instead of the serial line (D2).
- The audit log says that the server connected again, after which record, and
  between which two records some are missing (D4).
- The server's queue holds 16 messages. When it is full the server stops
  reading, and the thread that empties it never waits for the kernel (D3).

## Capabilities

### Modified Capabilities

- `control-plane`: what happens when the vsock connection ends; the bound of
  the server's queue.

## Impact

- No new version of the control protocol, and no change to its frames.
- A client gets an error where it waited for ever. A client that watches a
  cell gets one too, as some of the output may be lost, and has to attach
  again.
- With a disk that stands still the kernel's queue fills and its connection
  ends, as when the server stops: records are lost then, and the log says it.
