# Keep room for the operator in the way to the host

## Why

The kernel sends the host everything over one connection: replies, audit
records and the output of cells. When more than 4 MiB wait there, the kernel
ends the connection (issue #669).

- **A cell can cut the operator off.** One watched cell that prints without
  pause ends the connection, with a server that runs normally. Measured on
  Firecracker with KVM: `list` was not answered any more, and the audit
  records that waited were lost.
- **Then the whole VM stands still.** The kernel goes on over the serial line,
  a byte at a time. With one cell that had 256 MiB to print this took 84 to
  110 s with KVM and 1,000 s without, and other cells on that CPU wait
  meanwhile: two of four clients got nothing for 20 s, not even the reply to
  their `run`.

## What Changes

- Output of cells goes into the queue while less than 2 MiB wait there, in
  equal parts for each watcher; the rest waits with its cell (D1).
- Audit records go into it while less than 2.5 MiB wait; the rest wait in
  their ring, which counts what it drops (D1).
- Once the host has been connected over vsock, frames no longer take the
  serial line: they wait for its next connection (D2).

## Capabilities

### Modified Capabilities

- `control-plane`: what fills the way to the host, and what happens between
  two connections.

## Impact

- No change to the control protocol, and none to what a cell runs: only the
  control loop sends less at a time.
- A cell that prints faster than the host reads loses output, as before: the
  kernel keeps 1 MiB of it, and says nothing of the rest. That silence is
  issue #676, not solved here.
- The server of `rhizo up` still makes one connection only. If that ends for
  another reason, the VM is out of reach until the next change (#669).
