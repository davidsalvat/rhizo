# One slow or failing provider call must not stop the broker

## Why

`rhizo accel serve` answers every connection from one `Broker` behind one
lock, held for as long as a request takes. Behind the `model` gateway a
request is an HTTPS call to a provider, with a 120 s timeout. Review found
two effects:

- **One call stops everyone.** While a provider thinks, no other session of
  the broker gets an answer, those of other domains and other engines
  among them.
- **One bad answer ends everyone's sessions.** A provider's 5xx, a timeout,
  or a reply without text comes back as `DeviceLost`, and on `DeviceLost`
  the broker drops every session of that engine. For a GPU that is right:
  its memory is gone. A hosted model keeps nothing the broker could lose.

`add-accelerators` records neither as a decision, and its spec says that a
lost device leaves other domains unaffected.

## What Changes

- **No lock is held across a provider call (design D1).**
- **A provider's error fails the request that met it (D2).** Only an engine
  that holds state on a device reports it lost.

## Impact

- Specs: `accelerators`.
- Code: `cli/src/accel.rs` and `cli/src/accel/api.rs`. The broker's
  protocol keeps its version.
- `accel.token_rtt_us` must not get worse.
