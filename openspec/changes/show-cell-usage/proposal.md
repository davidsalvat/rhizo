# What each cell uses

## Why

`rhizo stats` shows the memory and the number of cells of the whole VM.
Which cell takes the memory, or the CPU, cannot be asked: `rhizo ps --tree`
shows limits, not use. An operator finds a runaway agent by killing cells
until the VM is quick again, and a program that places cells has nothing to
go by.

## What Changes

- **`rhizo stats` gains a table** under its summary: a row per running or
  suspended cell with its CPU time, memory, files, sockets, descriptors, and
  model sessions with the tokens they hold. `rhizo stats <id>` shows one.
- **`--json`**: one object per line, for programs.
- **The scheduler counts the CPU time of a cell from the first time somebody
  asks for it.** Cells nobody asks about are not counted, as today.
- One request in parts, as `list` has, in control protocol version 17
  (reserved).

### Out of scope

- Volumes: what one holds belongs to the volume, which several cells may
  share. `rhizo volume ls` shows it (`add-volumes`, D9).
- All the tokens a cell ever used: the kernel does not count them. What an
  accelerator handle may use is its budget.
- Bytes sent and received, percentages, history, `--watch`.
- A cell reading its own use.

## Capabilities

### Modified Capabilities

- `control-plane`: the request, the table and the JSON.
- `scheduling`: CPU time counted on request.
- `isolation`: what a cell learns from it.

## Impact

- `crates/rhizo-sched`: the count, beside the shares.
- `crates/rhizo-control`: one request and its rows.
- `kernel/src/cell/ops.rs` and `accel.rs` (reading one cell),
  `kernel/src/control.rs` and a new `kernel/src/control/usage.rs`. The types
  `Live`, `Shared` and `Host` get no field.
- `cli`: `args.rs`, a new `usage.rs`.
- The snapshot format does not change.
- Hotspot: the control protocol version.
