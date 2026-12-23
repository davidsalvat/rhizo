# Design: end a watch when its client goes

## Context

- **Watches.** The control kernel keeps, for each cell it knows, the
  identifiers of the requests that watch it (`Entry::watchers` in
  `kernel/src/control.rs`). Three requests add one:
  - `output`;
  - `run` with `watch`;
  - `fork` with `watch`, once per cell it makes.
- **Flush.** `flush` takes a watched cell's new output and sends each
  chunk once per identifier in the list. A cell with no watcher keeps
  its output, up to `KEPT_OUTPUT` (1 MiB, the newest), for the first
  watcher to come.
- **The list only shrinks at the cell's end.** The `Ended` drain in
  `flush` is the only place an identifier leaves it.
- **The relay.** The server of `rhizo up` (`cli/src/serve.rs`) gives
  each client request an identifier of its own and routes the kernel's
  frames back by it. A route is dropped after its last frame, or after
  a write to its client fails.
- **Found by** `diff_saves` in the `control` step (diff-save 3.1).
  - `rhizo attach 5` read up to `filled` and ended.
  - The cell was granted `go`, and printed `wrote` within a millisecond
    or so.
  - The kernel sent `wrote` to the ended `attach`, the only watcher
    left. The relay could not write it and dropped it.
  - The next `rhizo attach 5` waited for a line that had already gone.
  - Dumps at the miss: the cell had looked for and found `go`, printed
    `wrote`, and was waiting for `check`. Its memory and its files were
    as they should be.
- **Measured on main** (6c93193, `control` step, AArch64; a counter
  was added for the measurement only and then removed). Scenario:
  `ballast await` is attached once up to `filled`, then attached and
  killed nine times. `go` and `check` are granted, and the cell prints
  `wrote` and `checked`, then exits. Once `rhizo ps` shows the cell
  exited, the host attaches again.
  - The kernel's list for the cell reached 10 watchers, one per
    `output` request. None of them was live.
  - `wrote` (6 bytes) and `checked` (8 bytes) each went out 10 times.
  - The last `attach` showed `[rhizo] cell 5 exited 0` and neither
    line. With no watcher live, the output is lost every time, not by
    timing.

## D1. A request that ends a watch

**Proposed: (a).**

(a) **`Request::Unwatch(id)`.** It names the identifier of an `output`,
`run` or `fork` request.
- The kernel removes `id` from every cell's list. A watching `fork`
  added it to several.
- The reply is `Done` with no body, whether or not `id` was listed, so
  that an `unwatch` racing a cell's end is no error.
- In a `scoped` request, only cells in the scope's subtree are touched.
- With no watcher left, a cell's output is kept as before its first
  watcher (`KEPT_OUTPUT`).

(b) **The relay ends watches only on its own side.** It would drop the
output of a gone client and keep it for the next `attach`. The kernel's
list would still grow with each `attach` that ended, and each chunk
would still go out once per dead entry. This hides the fault, it does
not mend it. Rejected by the coordinator.

(c) **A new watcher gets the kernel's backlog.** This changes what
`attach` shows. Rejected by the coordinator.

## D2. Who says goodbye

The server of `rhizo up` does, for every client:
- **When.** Its client thread sees the connection close (a read of 0
  bytes or an error).
- **What it sends.** `unwatch` for each of that client's routes that
  stream (`Route::ends` is `Some`), by the relay's identifier of that
  route.
- **The same on a failed write.** A write to a client that fails marks
  the route gone in the same way, and sends `unwatch` for it if the
  client thread has not already.

A client cannot end another client's watch. `unwatch` is not a request
clients send: a client that sends one is refused by the relay
(`Error::Invalid`), because the identifiers it knows are its own, not
the kernel's.

## D3. Output on its way to a client that has gone

**The race.** A client closes, and the next command, say `grant go`,
comes on another connection. Its frame can reach the kernel before the
`unwatch`, or before the relay has even seen the close. The cell then
prints, and the kernel sends that output to the gone watch.

**Proposed: the relay keeps it for the next watch of the same cell.**
- **What is kept.** Output the kernel sends to a gone route, until the
  kernel's `Done` for its `unwatch`, goes into a buffer per cell:
  - keyed by the `cell` of the `Output` frame;
  - up to 1 MiB, the newest kept, as the kernel keeps;
  - an `Ended` on a gone route is not kept: the kernel sends one again
    to the next watcher.
- **Who gets it.** The next watching request on that cell (`output`)
  gets the buffer right after the kernel's `Done` for it, then the
  cell's output as the kernel sends it.
- **No line twice, no line lost.** The control channel carries frames
  in the order the kernel sent them. For a chunk on a gone route:
  - It came before the new watch's `Done`: the kernel sent it before it
    had the new watch, so the new watch never gets it. It is held and
    given to the new watch.
  - It came after that `Done`: the kernel sent it to the new watch too.
    The relay drops it.
- **What is the client's.** Output the relay wrote to a client before
  its connection closed was delivered. If that client exits without
  reading it, it is lost, and the spec says so.
- **What `diff_saves` relies on.** `Chat`'s `Drop` waits for the
  `attach` process to exit before the next command runs. So `wrote`
  always comes after the close, and is kept for the next `attach`.

## D4. A bound on watchers per cell

At most 16 watchers per cell (`MAX_WATCHERS`).
- **On `output`,** a request over the bound is refused with
  `Error::Invalid`, "too many watchers".
- **On a watching `run` or `fork`,** the new cells have no watcher
  yet, so the bound does not apply.
- **Why 16:** today a cell has one or two (`attach`, `chat`). The bound
  is there for a host that never sends `unwatch`, such as an older
  relay or a program on the vsock. It is not a limit on use.

## D5. Protocol version

- **The number.** The new request needs a version, which the
  coordinator gives when the code is ready (volumes hold 8, and
  `list-in-parts` was told 10).
- **Encoding.** `Request::Unwatch` encodes only at that version;
  `encode_as` of an older version returns `Error::Version`.
- **An older kernel.** The relay sends no `unwatch` to a kernel that
  speaks the version before. D3 still keeps the lost line for the next
  `attach`, but the kernel's list still grows.

## Tests

- **`control` step, AArch64 and x86_64.**
  - "Output while nobody watches": the cell prints its line and ends
    after its `attach` ended; the next `attach` shows the line, then
    the end. On main it shows only the end, every time.
  - "One copy per watch": after N `attach`es that ended, the cell's
    next output goes out once. It is counted from the relay's frames
    with `--json`, or from the console of a test build; to be settled
    in the code pull request.
  - "Too many watchers": the 17th `output` is refused.
  - `diff_saves` as it is, with no sleep, passing every time.
- **Host tests.**
  - `rhizo-control`: `unwatch` encodes, decodes, and is refused at the
    version before.
  - `rhizo-cli`: the relay's logic of D2 and D3, made a plain type that
    takes frames and closes and returns frames to write and requests to
    send:
    - held before the new `Done` and given;
    - dropped after it;
    - the bound;
    - a client's `unwatch` refused.

## Not affected: #323 and #337

- **#337, and two of the failures in #323's comments.** These are the
  in-kernel test `loaded_sessions_need_a_binding` (`suspend` returned
  `None`, `kernel/src/tests/accel.rs:449`). In-kernel tests use no
  control kernel and no watchers.
- **The other two failures in #323** (and its first run, f73b354). These
  are `rhizo module build` failing with "the cell is not running". It
  watches its builder with a single watching `run` and then calls
  `freeze`. One watch that has not ended cannot lose output this way.
  The builder had ended, or was not live, when `freeze` came. That is a
  different fault.
