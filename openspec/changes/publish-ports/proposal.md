# A cell's port on the host

## Why

A cell can run a web server, a database or a notebook, and nobody outside
the cell can reach it. A cell connects out through the card if its policy
allows, or answers another cell over a channel, but nothing opens a
connection into it. With an ordinary Linux in a container people write
`-p 8080:80` and open the page.

## What Changes

- **`rhizo run --publish 8080:80`** and **`rhizo load --publish 8080:80`**:
  the server of `rhizo up` listens on port 8080 of this host and carries
  each connection to port 80 of the cell. `rhizo ps` shows the ports.
- **On 127.0.0.2, not on `localhost`**, unless the operator names another
  loopback address (design D2). An address other machines can reach needs a
  flag that says so.
- **Through the control channel** (vsock), as frames of its own: `connect`
  and `bytes`. Inside the kernel each is a connection on the cell's own
  loopback network. The network card still answers no connection from
  outside.
- **Two metrics**: one request's round trip and the throughput each way.

### Out of scope

- UDP, IPv6, Unix sockets.
- Ports of cells that already run and of copies (design, "Later").
- Starting or resuming a cell because somebody connects.
- TLS, names, a proxy that knows HTTP.

## Capabilities

### New Capabilities

- `published-ports`: who listens, what a connection reaches, what the cell
  gains, the bounds, and what suspend, copies and lost links do.

### Modified Capabilities

- `control-plane`: `--publish`, and protocol version 15 (reserved).
- `isolation`: a published port as a way out of the cell.
- `benchmarks`: its metrics.

## Impact

- `cli`: `args.rs`, `watch.rs`, `serve.rs`, a new `publish.rs`.
- `crates/rhizo-control`: two requests and one message for the kernel, one
  request that only the server answers.
- `kernel/src/control.rs`, a new `kernel/src/control/publish.rs`; one
  function of `kernel/src/cell/ops.rs`. The shared types `Live`, `Shared`
  and `Host` get no field.
- `crates/rhizo-net`: one function that resets a connection. No path a
  cell's calls take changes.
- The snapshot format does not change.
- Hotspots: the control protocol version, `docs/security.md`.
