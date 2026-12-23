# One slow or failing provider call must not stop the broker

## Why

`rhizo accel serve` answers every connection from one `Broker` behind one
lock, held for as long as a request takes. Behind the `model` gateway a
request is an HTTP call to a provider, which may think for 120 s. Two host
tests, over the broker's real listener with a fake provider, show what
follows (design, "Reproduced"):

- **One call stops everyone.** While the provider held back the answer to
  one session, a session of another domain got none.
- **One error ends everyone's sessions.** After one answer with status
  500, the next turn of a session of another domain failed with
  `NoSession`. The broker takes the error for a lost device and drops
  every session of that engine. For a GPU that is right: its memory is
  gone. A hosted model keeps nothing the broker could lose.

A third was found by reading: a turn is two frames, `Append` then
`Generate`. When the second fails, the text of the first stays in the
broker's transcript and in the kernel's copy, so a cell that sends its
turn again has its text there twice.

`add-accelerators` records none of these as a decision, and its spec says
that a lost device leaves other domains unaffected.

## What Changes

- **No lock is held across an engine's HTTP call, and the connection's
  reader never waits for one (D1, D2).**
- **Calls in flight are bounded, in all and per domain (D3).**
- **A provider's error fails the request that met it (D4).**
- **A turn is one frame and happens whole or not at all (D5):** broker,
  kernel and snapshot agree on the context after a failure, and the cell
  tries again by sending the same turn. The frames between the kernel and
  the broker go from version 3 to 4.

## Capabilities

### Modified Capabilities

- `accelerators`: independent provider calls, and what a failed turn
  leaves.

## Impact

- `cli/src/accel.rs`, `cli/src/accel/`, `crates/rhizo-accel/src/frame.rs`,
  `kernel/src/cell/accel.rs`, `xtask/src/fake_api.rs`.
- The kernel and `rhizo accel serve` must be of the same version, as with
  versions 2 and 3 of the frames. What a cell writes and reads on a
  session, the snapshot format and the control protocol do not change.
- `accel.token_rtt_us` must not get worse.
