# Design

## D1. A child of the same program

The parent binds the listening socket, reads the configuration and the
lockfile, and starts `/proc/self/exe` with a hidden command. The child gets
the socket and a pipe as descriptors and everything else closed. The lockfile, the token and the
configuration come through the pipe: arguments show in `ps`.

The parent goes on being the only one that decides: it registers a build,
ends it, and reads its summary, one line each way. If the child dies the
build fails; it is not started again.

Lost alternatives:

- *`fork` without `exec`.* The child would hold a copy of the parent's
  memory, the operator's secrets included, and other threads may hold locks.
- *A container or a second VM.* Needs privileges or an image, for a process
  of about 1,000 lines.
- *The proxy in a cell.* The right end: the project's own isolation. A cell
  would need TLS, a persistent cache and egress to the index, and the builder a
  channel to it. Too much for this change, which does not stand in its way.

## D2. Two layers, because neither is enough

**Landlock** (files, TCP ports, signals), set by the child on itself:

- read and write below `proxy/cache` only; read `/etc/resolv.conf`,
  `/etc/hosts`, `/etc/nsswitch.conf` and the libraries name lookup loads;
- `connect` over TCP only to the ports of `index` and `files`, and 53;
- no `bind` over TCP: its socket is bound already;
- where the kernel has it (6.12), no signal or abstract Unix socket outside.

Landlock rules name ports, not addresses. The proxy may therefore connect to
any host on the index's port. The check of hosts at each redirect stays, but
in the same process: a proxy that is taken over can reach others there.

**seccomp**, because Landlock does not cover connecting to a Unix socket by
its path in the kernels in use, and the control socket is one:

- `socket` for `AF_INET`, `AF_INET6` and `AF_NETLINK` (name lookup) only;
- no `execve`, `ptrace`, `process_vm_*`, `pidfd_getfd`, `io_uring_*`,
  `bpf`, `mount` or `setns`: refused with `EPERM`.

A list of what is refused, not of what is allowed: `rustls`, the allocator
and the C library change what they call, and a list of allowed calls that
breaks a build in production gets turned off. Unknown architectures of a call
(`x32`, 32-bit) are killed, so the numbers cannot be read another way.

Before both: `no_new_privs`, no core dump, not dumpable, and limits on
memory (512 MiB) and descriptors (1024).

## D3. What the parent believes

The child's lines are bounded in length and count, parsed as one JSON object
with known fields, and shown with control characters escaped. What a build
installs does not rest on them: the builder checks each file against the
lockfile's hash, and the host computes the tree's digest
(`host-computes-tree-digest`). A child that lies can only fail a build or give
the audit log false counts, which are marked as the proxy's word.

## D4. Order

The root certificates are read, and the listening socket bound, before the
confinement. Confinement comes before the first thread: Landlock and seccomp
hold for the calling thread and those it starts later.

## D5. Cost

One process start per build, against seconds of installing. The byte path
does not change. To be measured with the first task.

## Not covered

A flaw in the host's kernel, side channels, and the index's own traffic: a
proxy taken over can still send out what it knows (the lockfile, the token of
a build under way and the cache) and fill the cache's directory.
