# Design

## D1. A child of the same program

The parent binds the listening socket, reads the configuration, the lockfile
and the root certificates, and starts `/proc/self/exe` with a hidden command.
The child gets the listening socket and one end of two socket pairs, and every
other descriptor closed. One pair carries lines of JSON: the lockfile, the
tokens, the certificates and the configuration (arguments show in `ps`), and
what the child says. The other carries the connections of D2, so that a
descriptor never arrives between two lines.

The parent decides: it registers a build, ends it, and reads its summary. If
the child dies the build fails; it is not started again. The parent keeps no
copy of the listening socket, so a builder is then refused at once instead of
waiting.

**Its terminal.** The child calls `setsid`, so it has no controlling terminal,
and its standard input, output and error are `/dev/null`. What it has to say,
the text of a panic included, goes through the pair as input the parent checks
(D5).

**When the build ends** the parent kills the child, and that is the end of it:
the filter lets it start threads only, so nothing is left running.

**If the parent dies** the child ends, in two ways:

- the kernel kills it: `PR_SET_PDEATHSIG` with `SIGKILL`, set before the
  filter, which then refuses the `prctl` that would undo it. The signal comes
  when the *thread* that started the child ends, so the main thread starts it;
- the pair reads end of file, which the child looks at once after setting that
  signal, for a parent that died before, and waits on afterwards. Both ends
  close on `exec`, so no other program holds the parent's.

Lost alternatives:

- *`fork` without `exec`.* The child would hold a copy of the parent's
  memory, the operator's secrets included, and other threads may hold locks.
- *A container or a second VM.* Needs privileges or an image, for a process
  of about 1,000 lines.
- *The proxy in a cell.* The right end: the project's own isolation. A cell
  would need TLS, a persistent cache and egress to the index, and the builder a
  channel to it. Too much for this change, which does not stand in its way.

## D2. The parent opens the connections

The child sends one byte, `index` or `files`: never a name, a port or an
address. The parent looks up the configured host, connects, and answers with
the socket (`SCM_RIGHTS`) or with a refusal. Any other byte ends the build.

So a proxy that is taken over reaches the two hosts it is for and no other.
Rules on ports would not give that: Landlock's name a port, not a host, exist
only since Linux 6.7, and leave UDP open until a later version still: with
`AF_INET` allowed, a taken-over proxy could send datagrams to anyone.

The parent never reads what comes over those sockets. TLS stays in the child,
so the parent parses nothing but one byte and the lines of D5. A name server's
answer is parsed by the parent's C library, as in every other `rhizo` command.

**Limits, kept by the parent:** one connection being opened at a time; 30 s to
open it, or a request's time if that is shorter; 1,000 for each build, refused
ones counted. A child that asks past them ends the build. Between builds it
gets none, which alone ends nothing: a build may end while its last request
asks. `rhizo proxy` serves one build, as `rhizo module build` does.

The child checks a request's own deadline before it asks and once it has the
socket. The parent cannot: it knows no request.

## D3. `ureq` with a connector of ours

`ureq::Agent::with_parts` (3.6.0) takes a `Connector` and a `Resolver`. Ours:

- the resolver returns a fixed address and looks nothing up;
- the connector asks the parent for a socket and wraps it for
  `RustlsConnector`, which stays as it is, certificates checked in the child.

What `ureq` lacks: `TcpTransport`, which wraps a `TcpStream`, is not exported,
so we write that wrapper ourselves (`Transport`, four methods). All of it is
under `ureq::unversioned`, which may change in a minor version but not in a
patch, as its documentation says. `cli/Cargo.toml` therefore asks for `~3.6`.

## D4. Two layers in the child, because neither is enough

**Landlock's file rules**: read and write below `proxy/cache`, and nothing
else. With no name lookup the child needs no `resolv.conf`, `hosts` or
libraries: the certificates come from the parent, and what the program loads is
loaded before. The first version (Linux 5.13) is enough, with two things to
mind:

- it refuses every rename to another directory, and the cache downloads into
  `cache/tmp`: the temporary file moves beside its final name, named after
  the build's token, since a build's files come one at a time. One that a killed
  proxy leaves is never served, and the next proxy deletes it once it is older
  than a build may take, since another proxy may be writing it;
- it cannot refuse `truncate` before 6.2, so seccomp does.

**seccomp**, for what Landlock does not cover:

| Refused | Why |
|---|---|
| `socket`, `socketpair`, `connect`, `bind`, `listen` | no connection but those it is given; the control socket is a path Landlock does not guard |
| `sendto` with an address or `MSG_FASTOPEN`, `sendmsg`, `sendmmsg` | a socket whose connection ended could be connected again by sending; `sendmsg` also passes descriptors |
| `io_uring_setup`, `io_uring_enter`, `io_uring_register` | they run other calls past the filter |
| `clone` but for a thread, `fork`, `vfork` | a process left behind would outlive this one (D1) |
| `execve`, `execveat`, `ptrace`, `process_vm_*`, `process_madvise`, `process_mrelease`, `pidfd_open`, `pidfd_getfd`, `kcmp`, `move_pages`, `migrate_pages`, `perf_event_open` | other programs, and other processes' memory |
| `kill`, `tkill`, `tgkill` but to itself, `rt_sigqueueinfo`, `rt_tgsigqueueinfo`, `pidfd_send_signal` | signals to other processes |
| `fcntl` with `F_SETOWN`, `F_SETOWN_EX` or `F_SETSIG`; `ioctl` with `FIOSETOWN` or `SIOCSPGRP` | the kernel would send the signal for it, once a socket becomes readable |
| `prlimit64` but on itself, `sched_setaffinity`, `sched_setscheduler`, `sched_setparam`, `sched_setattr`, `setpriority`, `ioprio_set` | they take another process's number: a limit on the parent's memory or CPU time could stop it |
| `add_key`, `request_key`, `keyctl`; System V `shm*`, `msg*`, `sem*`; `mq_open`, `mq_unlink` | shared with the user's other programs, and no file rule covers them |
| `ioctl` with `TIOCSTI`, `TIOCLINUX` or `TIOCSCTTY` | typing on a terminal for the operator, or taking one (D1) |
| `truncate`, `chmod`, `chown`, `setxattr`, `removexattr`, `utimensat`, `file_setattr` and their variants, `inotify_add_watch`, `fanotify_*` | Landlock does not refuse them (the first before 6.2), and the child is the operator's user: it could open the operator's files to others, or watch them |
| `bpf`, `mount` and its newer calls, `pivot_root`, `chroot`, `setns`, `unshare`, `clone` with a new namespace, `prctl` but for a thread's name, `syslog` | more rights, fewer rules, or the kernel's log |

Refused calls answer `EPERM`. Where the table names an argument, the filter
compares the 32 bits the kernel reads: comparing 64 would let a caller pass by
setting the upper ones. `prlimit64` with process number 0 stays, because the C
library reads its own limits with it, and so does `tgkill` to its own process,
which is how a program aborts. `clone3` answers `ENOSYS`: its flags are in
memory, which no filter reads, and the C library then calls `clone`.

Looked at and left: no Landlock rule covers `stat`, `access`, `readlink` or
`getxattr`, so the child can still learn which of the operator's files exist,
their size and dates, but not read them; timers and `mq_notify` signal only the caller's own
process; POSIX shared memory is files, which Landlock refuses; `flock` and
record locks need a descriptor the child does not have.

It is a list of what is refused, not of what is allowed: `rustls`, the
allocator and the C library change what they call, and a list of allowed calls
that breaks a build gets turned off. A new kernel call is therefore allowed
until someone adds it here. In exchange the list is one table in the code: the
filter is built from it, and the test walks it and fails on an entry it has no
attempt for. In the test the filter answers with an error number no call uses,
so that a refusal by the kernel is not taken for one by the filter. Calls of
another architecture (`x32`, 32-bit) end the child, so the numbers cannot be
read another way.

With both: `no_new_privs`, no capabilities (an operator may be root), no core
dump, not dumpable, and limits on the memory it may write (512 MiB,
`RLIMIT_DATA`: a limit on addresses would count what the allocator only
reserves) and descriptors (1024).

## D5. What the parent believes

The child's lines are bounded in length and count, parsed as one JSON object
with known fields, and shown with control characters escaped. It may answer
only what it was asked, so one answer at most waits in memory, and it has 60 s
to take an order and as long again to answer it. What a build
installs does not rest on them: the builder checks each file against the
lockfile's hash, and the host computes the tree's digest. A child that lies
can only fail a build or give the audit log false counts, which are marked as
the proxy's word.

## D6. Order

Landlock and seccomp hold for the calling thread and those it starts later, so
the child confines itself before its first thread and before it accepts. The
parent asks the kernel for Landlock before it starts the child, and tells it
the cache's directory.

## D7. A host without the file rules

`--proxy-can-change-my-files` lets the build go on where Landlock is missing. It
is named for the worst that is lost. The proxy could then read and write what the
operator can, terminals under `/dev/pts` included: it could print on them and
read what is typed. It could not type (`TIOCSTI` is refused), but it could change
a file the operator's shell runs later, so in the end it could run commands as the
operator. The option's help says this.

seccomp, the closed descriptors, the limits and the parent's connections still
apply: from the proxy's own process there is no other host and no control
socket. `rhizo` prints the option at the start of the build and the audit log
records it. Without seccomp's filters there is no option: the build is refused.

What was checked, by published version. Only the first was tried, and there
only the call that asks Landlock for its version.

| Kernel | Landlock | Source |
|---|---|---|
| 6.18.44, a cloud VM | version 7 | asked the kernel |
| WSL2, 6.6.107.1, x86_64 and arm64 | on by default; its version has no TCP rules. seccomp filters on | Microsoft's published configuration; not tried |
| Ubuntu 22.04, Fedora 35, Arch, Alpine | on by default | Landlock's authors, 2024; not tried |
| RHEL 9.6 and its rebuilds | on by default since `5.14.0-568.el9` | Landlock's authors; not tried |

Debian's stable kernels were not checked. A user's own `.wslconfig` or boot
line can turn Landlock off anywhere: `rhizo` asks the running kernel.

## D8. Cost

One process start per build and one message per connection, against seconds of
installing. The bytes of a file take the path they take today. To be measured
with the first task.

## Not covered

A flaw in the host's kernel, and side channels. A proxy taken over can still
send what it knows (the lockfile, a live build's token, the cache) to the index
or the builder, fill the cache's directory, and see file names and dates outside
it, which neither layer hides.
