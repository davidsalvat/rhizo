# Give the package proxy a process of its own, with only what it needs

## Why

The package proxy talks to two parties nobody vouches for: a builder that
runs a package's code, and an index on the internet. It is threads inside
`rhizo module build`, so a flaw in it (or in TLS, HTTP or JSON beneath it)
has everything the operator has: the control socket, which reaches every
cell and grant, the audit log, the module being written, and the signing
keys' files. No such flaw is known. Its rights are the finding.

## What changes

- **`rhizo module build` and `rhizo proxy` start the proxy as a child
  process** that confines itself before it reads a byte from either party.
- **The child keeps** its listening socket, the cache's directory and two
  sockets to its parent. TLS, HTTP and JSON run there.
- **The child cannot open a connection.** The parent resolves and connects,
  to the two configured hosts only, and hands the connected socket over. The
  child asks with one byte: the index, or the file host.
- **The parent keeps** the audit log, the build's outcome and a limit on
  connections. What the child says is a stranger's input.
- **On a host without Landlock's file rules** (before Linux 5.13, or turned
  off) the build is refused, unless `--proxy-can-change-my-files` is given.

## Out of scope

A user of its own for the proxy (it needs root to set up), and the rest of
`rhizo`'s host processes: the background server and the accelerator broker
could use the same confinement in changes of their own.

## Impact

`cell-modules`; `cli/src/{proxy,build,main}.rs`, new files in `cli/src/proxy/`
and a new `cli/src/confine.rs`.
No new dependency: Landlock and seccomp through `libc`, and `ureq`'s own
connector interface, both already there. `ureq` is pinned to one minor version
(D3). No kernel change, no change of the proxy's or the control protocol.
