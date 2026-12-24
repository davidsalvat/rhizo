# Bound what the package proxy and a build can cost the host

## Why

A builder, a local process or a hostile index can make `rhizo module build`
spend without limit:

- Every request is logged with its whole path, with or without a live token,
  so a client can fill the disk the audit log is on.
- `until`, which reads what the builder prints, has no deadline and no limit
  on a line: a silent builder hangs the command, one that prints no newline
  grows it.
- The upstream time limit is one hour *per call*. With 3 attempts of up to 6
  calls, one request can last 18 hours. A client that reads slowly keeps its
  place for as long as it likes. A build's end stops nothing already running.
- An index page is parsed into a tree of every value it holds, eight pages at
  once: several GiB for 64 MiB of small values.
- A saved cell is received into memory with no limit of size or time.

Honest builds suffer too. The proxy sends nothing until it has a whole file,
and the builder's script gives up after 60 s of silence, so a download that
takes longer fails the build.

## What changes

- **One deadline per request** (30 minutes) covers its hops, retries, body
  and reply, and never passes its build's. The end of a build stops its
  requests. A build that outlived its time fails.
- **One request goes upstream at a time**: one page in memory, and a file asked
  for twice at once is fetched once. Pages are read into the fields used.
- **The log is bounded**: 10,000 requests per build, 1,000 that name no live
  build per proxy, 512 characters per text.
- **`module build` waits one build time** for each builder, and refuses a line
  over 64 KiB.
- **The builder's script waits** for a file as long as its build lasts.
- **A received transfer** holds at most the VM's memory and fails after 60 s
  with no byte.

## Out of scope

Places held by local processes that send no request (256 in all, 60 s each),
and the proxy's rights on the host: a change of its own.

## Impact

`cell-modules`, `control-plane`; `cli/src/{proxy,build,client}.rs`, one call
in `cli/src/{chat,main}.rs`, `cells/python/rhizo_build.py`, and `Transfer` in
`xtask/src/control.rs`. `serde` with `derive` becomes a direct dependency of
`rhizo-cli` (MIT OR Apache-2.0, already built beneath `serde_json`).
