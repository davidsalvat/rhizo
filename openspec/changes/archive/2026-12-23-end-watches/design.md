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

**Decided by the coordinator: (a), naming the watch's cells (point 5 of
the review).**

(a) **`Request::Unwatch { id, cells }`.** `id` is the identifier of an
`output`, `run` or `fork` request; `cells` are the cells it watches.
- The kernel takes `id` out of the list of each cell named. A cell that
  is gone is skipped.
- **Unscoped, the relay's alone (decided by the coordinator, second
  review).** The relay sends it unscoped, also for a scoped client's
  watch, and the kernel refuses a scoped `unwatch` (`Denied`). Scoped,
  it would fail with `NoCell` once the scope's root ended, and skip a
  cell moved out of the subtree since: in both cases the watch would
  stay.
- The reply is `Done` with no body, whether or not `id` was listed, so
  that an `unwatch` racing a cell's end is no error.
- With no watcher left, a cell's output is kept as before its first
  watcher (`KEPT_OUTPUT`).
- **Why it names cells.** Taking `id` out of every cell's list walks
  the whole table at each detach. Measured with the kernel's `Entry`
  (168 bytes) on the host, 65,536 cells, release build, on a 4-CPU
  machine at load 13: 0.71 to 0.78 ms per walk; finding the last cell
  by identifier, as `entry()` does for every request that names a
  cell, took 0.48 to 0.56 ms. In a guest under TCG both are many times
  that, over 1 ms. So `unwatch` names the cells, and costs one lookup
  per cell: a binary search, as the table is in order of identifier
  (`Server::at`), then at most 16 watchers. With 65,536 cells: for 1
  cell, at most 17 comparisons of identifiers and 16 of watchers; for a
  watching fork of 1,024 cells, at most 17,408 and 16,384, where a walk
  of the table testing each against the names would make up to
  67,108,864. An index of cells by
  identifier, which would make every such lookup constant, is another
  change.
- **The relay always knows the cells.** For `output`, the request names
  its cell. For a watching `run` or `fork`, the reply names them. If
  the client goes before that reply, the relay waits for it, then sends
  `unwatch` (a refused request made no watch, and needs none).

(b) **The relay ends watches only on its own side.** It would drop the
output of a gone client and keep it for the next `attach`. The kernel's
list would still grow with each `attach` that ended, and each chunk
would still go out once per dead entry. This hides the fault, it does
not mend it. Rejected by the coordinator.

(c) **A new watcher gets the kernel's backlog.** This changes what
`attach` shows. Rejected by the coordinator.

## D2. Who says goodbye

**Decided by the coordinator, with point 6 of the review.**

The server of `rhizo up` does, for every client.
- **Gone.** A client is gone when a read from its connection returns 0
  bytes or an error, or when a write to it fails, whichever the relay
  sees first.
- **Half-closed clients.** A read of 0 also comes from a client that
  only shut down its write side and still reads. It is gone all the
  same, and its watches end. None of ours does that:
  - `rhizo` clients (`cli/src/client.rs`) never shut down a side;
  - `rhizo scope` shuts down both sides of its connection to the
    server once its own client is gone (`cli/src/scope.rs`);
  - `xtask/src/control.rs:1165` shuts down the write side of a TCP
    stream that carries a snapshot to the guest, not of a connection to
    the server.

  A client that wants output must keep its write side open. The spec
  says so.
- **What it sends.** `unwatch` for each of that client's routes that
  stream (`Route::ends` is `Some`), by the relay's identifier of that
  route.

A client cannot end another client's watch. `unwatch` is not a request
clients send: a client that sends one is refused by the relay
(`Error::Invalid`), because the identifiers it knows are its own, not
the kernel's.

## D3. Output on its way to a client that has gone

**Decided by the coordinator, with points 1 to 3 of the review.**

**The race.** A client closes, and the next command, say `grant go`,
comes on another connection. Its frame can reach the kernel before the
`unwatch`, or before the relay has even seen the close. The cell then
prints, and the kernel sends that output to the gone watch.

**The relay keeps it for the next watch of the same cell, under these
rules.**

The relay reads the kernel's frames in the order the kernel sent them.
For each cell, it knows its routes in the order their watches were
accepted (the order of the kernel's `Done` for them). Each route is
**live** (client connected) or **gone** (client gone, its `unwatch` not
done yet). When the kernel's `Done` for an `unwatch` comes, the route is
dropped.

- **Rule 1: held only when nobody live saw it.** A chunk on a gone route
  is held only if no route of that cell is live and accepted. A live,
  accepted route was listed when the kernel sent the chunk, so its
  client already has it. A route whose `Done` has not come yet was not
  listed, and does not count.
  - **What decides it.** The state of the cell's routes when the relay
    reads the chunk.
  - **When the live client closes too.** Chunks read before the relay
    saw it go were that client's, and are not held. Chunks read after
    are held under rule 2.
- **Rule 2: held once, by its copies (second review).** The kernel
  sends each chunk to all of a cell's watches one after the other, in
  the order it accepted them, with no other frame between (`flush`).
  The relay's order of the cell's routes is the same, as every change
  to the kernel's list (a `Done` for an `output`, an `Ended`, the
  `Done` of an `unwatch`) comes to the relay in the channel's order.
  So the relay reads a chunk's copies as a round, and knows its last
  one: the copy for the last route.
  - It counts the copies it gives to live clients, less those whose
    write fails. Once the last copy is read, and its write done, the
    chunk is held if that count is 0, once.
  - Liveness is taken per copy, so a client seen gone between two
    copies is counted right: with the order [A gone, `unwatch`
    pending; B gone but not seen yet], A's copy finds B live; B's copy
    is held, read gone or not written.
  - An earlier rule, holding only from the gone route accepted first,
    lost the chunk in that case: B, not the holder, had its copy
    dropped.
- **Output not written (`missed`, found in the code).** The relay
  writes a frame after reading it, unlocked. A write that fails makes
  the client gone, first in the relay's state and then in its table
  of streams, so no frame is left unwritten while its route still
  looks live. The output is given back:
  - **A copy.** It counts as not given to a live client, under rule 2.
  - **Held output handed to a new watch at its `Done`.** That output
    was that watch's alone, so it is held again if no live watch is
    left on the cell.
- **A request read after its client went.** Its route is gone from
  the start, and its watch is ended once the kernel accepts it.
- **Rule 3: given once, in order, only to what the kernel accepted.**
  - **To whom.** The held chunks of a cell go to the next `output`
    request on that cell, only after the kernel's `Done` for it. A
    `Failed` gets nothing. So a scoped client gets only what the
    kernel let it ask for.
  - **Order.** They go right after that `Done`, before anything else
    on that route. The kernel's kept output for the cell, sent at its
    next flush, comes after them. It is newer: what the cell printed
    once nobody was listed.
  - **Hand-over.** A chunk on a gone route read after that `Done` was
    also sent to the new watch, so under rule 1 it is not held.
- **An `Ended` on a gone route is not held.** The kernel sends one
  again to the next watcher.
- **Room.**
  - Each cell holds up to 1 MiB, the newest kept, as the kernel keeps,
    in one queue of bytes: many small chunks cost no more than their
    bytes. It goes out in frames of `MAX_OUTPUT`.
  - The whole relay holds up to 16 MiB. Past that, the buffer of the
    cell held into least recently is dropped whole, which covers cells
    nobody attaches to again.
  - A buffer is dropped when its cell is forgotten. The relay knows
    this when:
    - the kernel answers a request on that cell with `NoCell`; or
    - the kernel gives `Done` to a `kill` of the cell after the relay
      has seen it end.
- **What is the client's.** Output the relay wrote to a client before
  it was gone is that client's. If the client exits without reading
  it, it is lost, and the spec says so.
- **What `diff_saves` relies on.** `Chat`'s `Drop` waits for the
  `attach` process to exit before the next command runs. So `wrote`
  always comes after the close, and is held for the next `attach`.

## D4. A bound on watchers per cell

**Decided by the coordinator, with point 4 of the review.**

- **The bound.** An `output` request is refused with `Error::Invalid`,
  "too many watchers", when its cell already has:
  - 8 watchers, for a scoped request;
  - 16, for an operator's (unscoped) request.
- **Why two bounds.** With one bound, a scoped client could fill the
  list and lock the operator's `attach` out. With two, it can never
  take the last 8 places. The kernel counts the list as it is and
  keeps no record of who made each watch.
- **Watching `run` and `fork`.** The new cells have no watcher yet, so
  the bound does not apply.
- **Why 16.** Today a cell has one or two (`attach`, `chat`). The
  bound is there for a host that never sends `unwatch`, such as an
  older relay or a program on the vsock. It is not a limit on use.

## D5. Protocol version

- **The number.** Version 9, previous 8, decided by the coordinator:
  `list-in-parts` takes 8, and this change lands after it. Request kind
  0x23 (`list-in-parts` takes 0x22).
- **Encoding.** `Request::Unwatch` encodes only at that version;
  `encode_as` of an older version returns `Error::Version`.
- **An older kernel.** The relay sends no `unwatch` to a kernel of a
  version before the one that brought it (`UNWATCH_VERSION`, not the
  current version, so that it stays right after the next bump). D3 still keeps the lost line for the next
  `attach`, but the kernel's list still grows.

## Tests

- **Host tests of the relay** (`rhizo-cli`), its logic of D2 and D3
  made a plain type. It takes frames from the kernel, requests and
  clients' closes, and returns frames to write and `unwatch`es to send.
  - Rule 1: a chunk read while a live route of the cell exists is not
    held, and one read after the last live route went is held.
  - Rule 2: two gone routes hold each chunk once. When the holder's
    `Done` comes before the other's, the chunks on either side of it
    are held once each.
  - Rule 3:
    - the held chunks are given right after the new `output`'s `Done`;
    - a `Failed` gets nothing;
    - a chunk read after the `Done` is not held.
  - Room: 1 MiB per cell, 16 MiB in all, a forgotten cell's buffer
    dropped.
  - A client's `unwatch` is refused. A client that shuts down its
    write side is gone.
- **`rhizo-control`:** `unwatch` encodes, decodes, and is refused at
  the version before.
- **`control` step, AArch64 and x86_64.**
  - "Output while nobody watches": the cell prints its line and ends
    after its `attach` ended. The next `attach` shows the line, then
    the end. On main it shows only the end, every time.
  - "Two closed watches": two `attach`es end, then the cell prints.
    The next `attach` shows the line once.
  - "A live watcher saw it": with one `attach` open and one closed,
    the cell prints. A third `attach` made later does not show the
    line.
  - "One copy per watch": after N watches that ended, the cell's next
    output goes out once. Settled in the code: the kernel sends a chunk
    once per identifier in the cell's list, so the test shows the list
    shrinks. Once 16 watches (8 of them scoped) are open, a 17th is
    refused; once all 16 closed, the kernel accepts an `output` again.
    So their `unwatch`es took them out, and the list holds only live
    watches.
  - "A scoped client cannot lock the operator out": a scoped client's
    9th `output` on a cell is refused, and the operator's `attach`
    still works. The operator's 17th is refused.
  - `diff_saves` as it is, with no sleep, passing every time.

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
