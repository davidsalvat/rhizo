# Design: provider calls outside the broker's lock

## Context

- `connection` reads a frame, takes `Mutex<Broker<E>>`, calls
  `Broker::handle` and writes the replies. `handle` runs the engine's call
  inside, so both the lock and the reader wait for the provider.
- The kernel sends all its sessions over **one** connection and matches
  replies by their request's identifier (`Link::reply`). It sends a
  session's next turn only once the last is answered, but it may send
  `Fork`, `Export` and `Close` meanwhile.
- `api` and `llama` make HTTP calls. `fake` computes in memory.

## Reproduced

Host tests on main fac0030, through the broker's listener on one
connection, with sessions in domains 1 and 2 on a fake provider:

| The provider | What happened |
|---|---|
| holds back the answer to domain 1's turn | domain 2's turn had no answer after 2 s, the test's limit |
| answers domain 1's turn with 500, then works | that turn: `DeviceLost`; the same session's next turn: `NoSession`; domain 2's: `NoSession` |

They are the tests of tasks 1.2 and 1.3.

## D1. Three steps

- `Engine` gives a **call** in place of an answer when a request needs
  HTTP: a closure that owns all it needs and borrows nothing.
  1. Under the lock: check the request, build the call, mark the session
     busy.
  2. On a thread of its own, without the lock: run the call.
  3. Under the lock: record the result, start what waited, then write the
     replies.
- `fake` answers at step 1, on the reader, as today: a thread there would
  only add its switches to `accel.token_rtt_us`.
- `llama` has one call in flight at a time: its server is one device.
- Each connection has a lock on its writer, so the replies of one request
  stay together. Replies of different sessions may come in another order.
  The kernel already allows it; nothing tests it, and task 1.6 does.
- **`Fork` is a call too** when it warms a new fork point: a request of
  one token that writes the shared prefix to the provider's cache. The
  source is busy during it, so a second fork at that point, and the
  source's next turn, come after it. The copy exists once `Forked` is
  sent, so its turns come after it as well: ten forks still write once.
- **A failed warm-up no longer refuses the fork.** Today it does, and the
  copy's waiting turns fail with it, although the copy needs nothing from
  the provider yet. Now the fork is answered with `prefilled` 0. The cost
  is that copies sent at once may each write the prefix. The next fork at
  that point does not try again.
- **Rejected: an asynchronous runtime.** It would be a new dependency for
  a few dozen threads.
- **Rejected: a broker per connection.** Budgets and routes are shared
  between them.

## D2. A busy session

- The reader never waits. A request for a busy session joins that
  session's queue and runs in order once the call before it ends.
- **Bound: 1,024 requests and 4 MiB of payload for each session.** The
  kernel has at most one turn, one restore or one `Export` there; the rest
  are forks, one for each copy made during the call, and 1,024 is what one
  cell may have in children.
- **Bound for the whole broker: 64 MiB, and 16 MiB for one domain.** It
  counts the frames that wait: behind a busy session, or for a place in
  D3. No cell pays for this memory of the host, so it needs a total.
- A request past any of these is answered `Unavailable` (D4) at once and
  its session goes on: the same request may work later. A `Close` is
  always taken.
- **One domain cannot use it all; four together can.** The others then
  still have every turn that can start at once answered, since only what
  waits counts. A turn that would have to wait fails with `EIO`, a save
  keeps a session's token ids without its KV, and a fork is refused: its
  copy starts from its token ids at its next turn (D5).
- **`Close` is answered at once.** The session takes no more requests.
  - With no `Fork` waiting, it ends there: its call's late answer is
    dropped, and the call and the queued requests are answered
    `NoSession`, so the kernel is owed nothing.
  - With a `Fork` waiting, the session lives until its last waiting fork
    is made. The copy's cell waits for the answer to the source's turn as
    well (`Link::fork`), so that answer is still sent. The queued requests
    after that fork are answered `NoSession`.
- A dropped call still runs until its provider answers or its time is up,
  and counts in D3's bounds until then.

## D3. How many calls at once

- Sessions do not bound them. `accel.mem` counts what a hosted session
  says (D7), not how many calls it makes. The constants allow 128 channel ends for a
  cell and 65,536 cells: **8,388,608 sessions**. A handle's
  `accel.sessions` is 4 by default, but the operator may set any number.
- **At most 64 hosted calls in flight, and at most 16 for one domain.** A
  thread waiting on a socket costs little; 64 is far above what one VM of
  agents needs and far below what hurts the host.
- Calls past either bound wait, and a free place goes to the waiting
  domains in turn, each one's calls in order. One domain never fills it.
  Four domains together can; a fifth then waits for a call to end.
  - One engine's calls or many's: hosted models share the 64.
  - `llama`'s one place goes to the domains in turn too.
  - A session's own next request waits for its domain's turn like any
    other, and does not take the place its call leaves.
- **A call has 120 s in all.** Before, 120 s was the limit of each read,
  with none for the connection or the writes, so a provider that sent a
  byte a minute held its place for ever. The time a call waits for a place
  does not count. `llama`'s check of its server counts in the call that
  needs it. An answer of more than 16 MiB is one the broker cannot read.
- **A kernel that takes no replies holds up its own only.** One answer may
  let another VM's session go on, so one step may have replies for two
  connections: each gets its own write. A write has 10 s for each MiB;
  then the connection ends, and its sessions with it. Without a limit
  every call that ends would leave one more thread waiting to write.
- If the host cannot start a thread, that request fails as in D4.

## D4. What an error ends

| The provider | The broker's failure | The cell reads | The session |
|---|---|---|---|
| refuses the request (4xx but for 408 and 429) | `Refused` | `EINVAL` | stays |
| 408, 429, 5xx, no connection, out of time, an answer it cannot read | `Unavailable` (new) | `EIO` | stays |

- No other session notices either.
- `EIO` means that the same turn may work later; `EINVAL`, that the
  provider will not take it.
- **`llama` does the same.** Its server's failure used to be `DeviceLost`,
  which ended every domain's sessions on it: one turn that took more than
  120 s was enough. The broker keeps each session's token ids, so nothing
  of a session is lost with the server: the next request computes what its
  slot no longer holds. A server that shares prompts is still refused, one
  turn at a time.
- `DeviceLost` stays for an engine whose sessions live on its device, as
  `fake`'s do. It ends that engine's sessions, as today.
- **A panic in a call** is caught on its thread and is `Unavailable`. No
  lock is held there, so nothing is poisoned. The broker's lock is taken
  even if poisoned: a panic while a request is recorded ends that request,
  not the broker.

## D5. What a failed turn leaves: nothing

**A turn that fails leaves the context as it was before it: in the broker,
in the kernel and in a snapshot. The cell tries again by sending the same
turn.** It is one rule for every failure, `EINVAL` and `EDQUOT` included.

*Why not keep the text and let the cell ask for the answer alone?* That
needs no new frame, but text the provider refuses would stay in the
transcript and fail every later turn: the session would be of no use
again. The cell would also have to know whether its text was kept.

- **One frame.** `Generate` carries the turn's tokens (frames version 4),
  so the broker takes a turn or refuses it whole. With two frames it
  cannot tell a turn's own `Append` from an earlier turn of `max` 0, whose
  tokens must stay. `Append` stays for those turns and for restores. A
  turn also costs one frame and one reply less.
- **Broker.** Its context changes only when the answer is recorded. The
  budget is checked for the tokens and `max` together, before the engine
  is asked.
- **Kernel.** Today a session's token ids take in a turn's tokens when it
  is sent. They stay so, for the memory quota, but the session remembers
  where the turn began. `Failed` cuts them back to there. A copy made
  during the turn keeps the same mark.
- **Snapshot.** A turn in flight when a save stops waiting is saved as an
  answer `EIO`. Its token ids are now cut back in the saved record too, so
  a copy loaded elsewhere may send it again. The format does not change.
- **A lost broker session.** After `DeviceLost`, `NoSession` or a lost
  connection, the kernel opened a new, empty session at the next turn, and
  the cell read an ordinary answer computed without its context. Now it
  puts the context back first, as a resume does (D10 of
  `add-accelerators`). If it no longer keeps the token ids, because the
  memory quota could not hold them, it has nothing to put back: every later
  turn on that session gets `EIO`, and the cell opens another. This applies
  to local engines too.
  - It waits for a turn: a broker that is down is not asked again and again
    for sessions nobody uses. Only a resume puts a context back at once.
  - If the broker refuses the context, the turns that wait fail with its
    error, and the next turn tries again. A session loaded on another model
    whose tokens differ is such a case.
  - A copy made while the context is not whole at the broker puts back its
    own. A suspend does not wait for a context on its way: it saves the
    token ids.

## D6. How long an answer may be

- An answer is one channel message of at most 64 KiB (`MESSAGE_MAX`) whose
  first word is 0: **16,383 tokens**. The kernel dropped a longer one, and
  the cell waited for it for ever.
- A turn whose `max` is above that fails with `EINVAL`. The kernel answers
  it when its turn to be sent comes, not when the cell writes it, so the
  cell reads its answers in the order of its turns.
- It fails even if the answer would have come out shorter: the cell learns
  of its mistake at once, not on the day the model says more.
- **`EINVAL` comes before `EDQUOT`**: a turn that is past both fails with
  `EINVAL`, since the broker, which checks the budget, never sees it.
- The broker refuses what no frame carries (262,141 tokens) by itself. It
  does not know a kernel's messages, and must not trust one to check: such
  a reply ended the connection, and with it every domain's sessions.

## D7. How much hosted transcripts may hold

The broker keeps each hosted session's transcript in the host's memory.
Nothing bounded it: `accel.mem` counted 0 there.

- **`accel.mem` counts a byte for each byte of text**, the answer asked
  for with it, and a turn past it fails with `EDQUOT`, as on a local
  model. A hosted model's token is a byte, so the kernel needs no change.
- **That does not bound the host.** The default of 256 MiB is for each
  handle: N handles may hold N times that. So the broker has bounds of its
  own: **128 MiB for one domain and 512 MiB in all**, refused at once with
  `EIO`, which means that the same turn may work later. `EDQUOT` always
  means the cell's own handle.
  - 128 MiB is about thirty contexts of a million of a model's own tokens.
  - A domain cannot take it all; four together can, as with what waits
    (D2).
  - A handle of more than 128 MiB on a hosted model meets this bound
    first.
- **These two count more than the text**, because forks make it cheap to
  hold more: a session of many one-byte messages holds far more than its
  bytes, and each fork copies it.
  - 64 bytes for each message.
  - A call's copy of the transcript, from its start to its end, even if
    its session closed meanwhile. So a turn needs room for the transcript
    twice, and the longest that still takes turns is about 64 MiB.
  - A fork's copy. With room for the copy but not for the call that warms
    the provider's cache, the fork is made without that call, as when it
    fails (D1).
- **What they leave out.** Text that grows by small turns may take twice
  its length. A call sends its copy as JSON, which holds the text once
  more, or six times if it is all control characters. If the 512 MiB
  are full:

  | What fills it | The host's memory |
  |---|---|
  | transcripts, no calls | up to 1 GiB |
  | half transcripts, half calls, ordinary text | up to 1 GiB |
  | the same, all control characters | up to 2.3 GiB |

  Besides, building a call copies its transcript once more, one call at a
  time. A provider's answer is read up to 16 MiB, so 64 providers' answers
  far longer than was asked for take 1 GiB, and twice that while read.
- **A context put back** (D5) counts the same: the same text, in parts of
  16,384 tokens, no more messages than its turns were. It fitted its
  handle before, so it fits again. It may meet the host's bounds halfway,
  if others took the room meanwhile: the turn behind it fails with `EIO`,
  and the next one goes on from the parts already there.
- **For an operator who upgrades:** a small `--accel-mem` on a hosted
  model takes effect for the first time. The help says what it counts, and
  the broker prints one line at the first request it refuses for it.
- `accel.mem` is checked for each session, against what the handle's
  others held when it was opened, as on a local model. Sessions opened
  together may pass it together; the host's bounds hold all the same.

## Known gaps

**A cell that reads no answers loses some.** Its queue holds 256 KiB, and
an answer that finds it full is dropped, as before. Four of the longest
fill it.


**A failed turn is charged to nobody.** A provider may work, and bill, for
a turn whose answer never came, as when the time ran out. The operator
sees it on the provider's bill only. It belongs with the charging of
device time, task 4.5 of `add-accelerators`, and is not solved here.

## Risks

- A domain of cells that open, ask and close keeps its 16 places busy with
  answers nobody reads. Only that domain waits for it.
- Frames version 4: a kernel and a broker of different versions close the
  connection, and its turns get `EIO`.
