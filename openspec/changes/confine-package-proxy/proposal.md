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
- **It keeps** its listening socket, the cache's directory, outgoing TCP to
  the index's ports, name lookups, and one pipe to its parent.
- **It has no** control socket, home, audit log, other program or other
  process to reach.
- **The parent keeps** the audit log and the build's outcome. The child
  reports counts and names, which the parent checks as input from a stranger.
- **On a kernel that cannot confine it** (Linux before 6.7) the build is
  refused, unless `--unconfined-proxy` says so on purpose.

## Out of scope

A user of its own for the proxy (it needs root to set up), and the rest of
`rhizo`'s host processes: the background server and the accelerator broker
could use the same confinement in changes of their own.

## Impact

`cell-modules`; `cli/src/{proxy,build,main}.rs` and a new `cli/src/confine.rs`.
No new dependency: Landlock and seccomp through `libc`, already there. No
kernel change, no change of the proxy's protocol.
