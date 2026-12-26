# Proposal: keep-kernel-endpoint

## Why

An agent that is suspended and resumed can no longer add modules or ask for
children (#794). The suspension closes the kernel's end of its kernel
endpoint, and nothing makes it again: a request fails with `EPIPE`, and the
host cannot give the cell another one, because the entry `/run/rhizo/kernel`
is still there (`Exists`). It never worked: suspended cells keep their other
handles since task 2.6 of `add-cell-hierarchy`, and the kernel endpoint came the day after
(#195) without a case for them.

## What changes

- A suspended cell keeps its kernel endpoint, with its rights, as it keeps
  its channels and accelerator sessions. Requests the kernel had not taken
  are answered once it is resumed.
- The host can give a kernel endpoint to a cell loaded from a file whose own
  reads as closed: it replaces the entry.

## Impact

- Specs: `snapshots`.
- Code: `crates/rhizo-net/src/endpoints.rs`, `kernel/src/cell/asks.rs`.
- No change to the snapshot format or the control protocol.
