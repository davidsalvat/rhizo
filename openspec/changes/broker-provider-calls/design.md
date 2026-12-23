# Design: provider calls outside the broker's lock

## Context

- `connection` takes `Mutex<Broker<E>>`, calls `Broker::handle` and
  encodes the replies. `handle` runs the engine's call inside.
- The `Engine` trait takes `&mut self`: right for one device, which does
  one thing at a time.
- The gateway (`accel/api.rs`) keeps, per session, the tokens so far and
  the route; the provider holds no session.

## D1. What the lock covers

- The broker's table (sessions, budgets, routes) stays behind its lock,
  held only to read or change it.
- A hosted session's turn becomes three steps:
  1. under the lock, check the request and take what the call needs (the
     session's transcript and route), marking the session as busy;
  2. without it, call the provider;
  3. under the lock, record the answer, unless the session closed
     meanwhile, in which case the answer is dropped.
- A second request on a busy session waits for the first, as today: a
  session's turns keep their order. Other sessions go on.
- An engine on a device keeps its own lock for its calls, apart from the
  table's: two sessions of one engine still take turns there, and those of
  another engine do not wait.
- **Rejected: an asynchronous runtime.** A thread per connection exists
  already, and it would be a new dependency.
- **Rejected: a broker per connection.** Budgets and routes are shared
  between them.

**One connection.** The kernel sends all its sessions over one connection,
so a reply that waits must not hold back the frames after it. Each frame
carries its request's identifier, and the kernel matches replies by it, so
the replies of two sessions may come in either order. The provider's call
runs in a thread of its own, and a lock on the connection keeps each
request's replies together. Threads are bounded by the open sessions, which
budgets bound already.

## D2. What an error ends

| The provider | The request | The session | Other sessions |
|---|---|---|---|
| refuses it (4xx) | fails | stays | stay |
| 5xx, timeout, no connection | fails | stays, its transcript as before the turn | stay |
| replies with no text | fails | stays, as above | stay |

- The errors come back with the codes the protocol has. Which one a cell
  sees, and that it can ask again, is fixed in task 1.1 against the
  kernel's present mapping to `EIO`.
- `DeviceLost` stays for `fake` and `llama-server`, whose KV dies with the
  engine, and still ends that engine's sessions.

## Risks

- A provider that takes 120 s holds one thread for that long: at most one
  for each open session.
- The routing by fork family counts on turns arriving in order to write the
  cache once. The first turn of a family therefore still finishes before
  its forks' turns go out; task 1.2 keeps the ten-forks scenario as its
  proof.
