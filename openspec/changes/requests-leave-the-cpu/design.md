# Design: requests-leave-the-cpu

Read from the code unless a line says measured. No code yet.

## D1. What happens today

The kernel's main loop reads every frame that has arrived, answers all of
them, and then lets cells run until the next frame arrives. It looks for one
before the first slice, so if a frame is always there no slice starts. The
other CPUs run cells only while the boot CPU does, so they wait too. A cell
can wait as long as the host keeps frames coming.

A client of `rhizo scope` may ask for its own subtree only, but what it asks
is answered in this same loop. Neither its socket, nor `rhizo scope`, nor the
server of `rhizo up` counts the requests on their way.

Measured on KVM with a release kernel: one CPU, a cell that computes outside
the scope's subtree, five machines, 30 runs of each case. Longest wait of that
cell in ms, median / worst. `publish-ports` paces cells' bytes in the same
loop; "with it" is #732.

| Requests always on their way | Firecracker, main | with it | Cloud Hypervisor, main | with it |
|---|---|---|---|---|
| none | 0.1 / 0.3 | 0.1 / 0.4 | 1.3 / 2.5 | 1.0 / 2.1 |
| a scope's, 8 | 0.2 / 0.4 | 0.2 / 0.3 | 6.8 / 66 | 6.3 / 55 |
| a scope's, 64 | 1.7 / 428 | 1.8 / 280 | 49 / 216 | 35 / 157 |
| a scope's, 8 connections of 8 | 1.6 / 99 | 1.8 / 149 | 21 / 166 | 21 / 150 |
| the operator's, 8 | 0.3 / 0.6 | 0.3 / 0.5 | 13 / 81 | 9.3 / 95 |

With one request at a time the worst was 2.6 ms: the host needs longer to
send the next than the kernel to answer. Pacing bytes changes nothing here.

## D2. The rule

The kernel answers requests for at most 2 ms, and the one it is at. If a cell
is ready then, cells have the CPU for the length of a slice (`SLICE_NS`, 10
ms) before the next request, or until none is ready.

- **The slice is time that cells ran**, not the time to the next look: for
  0.2 s after a request the kernel looks every 50 µs, and a slice that ended
  there would leave cells 2 % of the CPU.
- **What requests took is kept until cells had their slice.** Else a host
  that sends 1.9 ms of requests, pauses for a look and goes on would never
  reach the 2 ms.
- **Reading counts.** The kernel stops reading the stream too, so what does
  not fit waits in the vsock's 256 KiB of credit and then in the host. The
  kernel keeps no queue of its own for it, and the order stays.
- **Ready** counts a cell from the moment its wait ended, though the
  scheduler has not looked at it yet: a request or a pass of bytes may have
  ended it, or its deadline passed. The question `publish-ports` D6 asks
  (`wants_cpu`) sees the first and not the second: sleepers join a queue
  only when a CPU takes its next cell, which does not happen while requests
  are answered. So the question here also compares the earliest deadline
  (`next_wake`) with the time. A yes that finds no cell to run (a CPU cap
  holds it) ends the cells' time at once.
- Cells ready for any CPU count, not only those for the boot CPU, since all
  wait for it.
- While no cell is ready, requests are answered without a limit.

**How long a cell waits.** With `n` cells ready before it on its CPU, at most

    (n + 1) · (S + 2 ms + r + p)

where `S` is a slice, `p` a pass of cells' bytes (2 ms and a piece each way,
`publish-ports` D6) and `r` the longest single request. For the only ready
cell of a CPU the wait is 2 ms + r + p, without `S`. `r` has no bound
of ours yet: a `fork` or a `save` of a large cell takes what it takes, and
the requests of cells themselves are `bound-request-looks`. So this change
promises a formula, not a number of milliseconds.

Requests can take a sixth of the time, and bytes another part beside them.
Together they leave cells about 10 ms of every 14.

**Considered: one slice after every request.** The bound is shorter, but a
burst of 64 requests would take 64 slices, 0.64 s. **Considered: only a limit
in the server.** It is a tool of the host, and the wait would then depend on
how fast the host refills the queue (D4).

**What the host pays.** Measured on KVM before and after, with one cell that
computes on one CPU, in ms (median / worst; Firecracker, then Cloud
Hypervisor):

| | before | after |
|---|---|---|
| longest wait of the cell, 64 `list` always on their way | 978 / 4,020; 642 / 2,264 | 2.1 / 2.2; 2.2 / 5.3 |
| one `list` at a time | 20 / 21; 20 / 24 | 20 / 22; 20 / 23 |
| one of 64 `list` always on their way | 1.1 / 21; 1.6 / 25 | 19 / 39; 20 / 61 |

One request at a time waits as long as before. One of many waits for the
slices between those ahead of it, so it can take several slices, and such a
host is answered about a tenth as often. With no cell ready nothing changes
(0.11 ms).

## D3. Its place in the loop

- `rhizo_sched` has `Pace` for bytes: a time owed to the cells, paid by the
  time they ran. Requests get a type of their own, `Turn`: what they owe does
  not grow with their time. Requests of less than 2 ms add up, and
  cells are owed a slice once the 2 ms are reached: one slice, however long
  the last request was, as the formula of D2 says.
- Requests are answered as they are read, one by one, instead of read all
  and then answered: the time is looked at between two.
- While cells are owed, a request that waits is no reason to end their run.
  What ends it is that they had their time, or that none is ready.
- `bytes` of connections keep their own pace. Behind a request that waits,
  they wait too, as the stream is one: while cells are owed, the kernel ends
  the frame of bytes it is at and begins no other, whatever it is.
- **A transfer in parts** spends the same 2 ms. While one moves, requests have
  half of them, or a host that never stops asking would keep it from moving.
- With no cell ready the loop does its other work (ends of cells, output, the
  audit log) at least after each 2 ms of requests.
- A cell with CPUs of its own needs the boot CPU to leave the loop, not a
  slice there: the boot CPU idles for that time, and looks as it does now.

What the kernel does on the boot CPU between two requests (ends of cells,
deadlines, audit) stays outside the rule: it does not grow with requests.

This needs one question more of the scheduler ("is a cell ready on any CPU"),
`Host::any_ready`. It is not `wants_cpu`, which asks for this CPU only: while
the boot CPU answers, the other CPUs run no cell either.

## D4. What is not known

With 64 on their way on Firecracker, the AMD machines had a worst wait of 2.6
ms. The one with an Intel Xeon 6975P-C had medians of 110 ms on main and 246
ms with paced bytes. About 33,000 requests were answered
there in a run, against 3,800 on AMD. **We believe** that the host
refills the queue there as fast as the kernel empties it, so that the loop
seldom sees it empty. We did not trace it, and one machine is no sample.

The rule does not depend on the reason: it looks at time, not at whether the
queue is empty. Task 1.2 says whether these waits go.

## D5. The server

**A number of places.** Requests of scoped clients on their way to the kernel
are 16 at most, all scopes together. Measured for a burst of 64 beside a cell
that computes, before the rule of D2 (median ms until the last answer, by
places):

| Places | 1 | 2 | 4 | 8 | 16 | 32 | 64 |
|---|---|---|---|---|---|---|---|
| `list`, Firecracker | 1280 | 640 | 320 | 160 | 80 | 40 | 21 |
| `list`, Cloud Hypervisor | 1280 | 640 | 320 | 60 | 24 | 21 | 20 |
| `fork`, Firecracker | 1279 | 640 | 320 | 120 | 56 | 41 | 22 |
| `fork`, Cloud Hypervisor | 1276 | 471 | 184 | 100 | 52 | 42 | 23 |

A round trip costs up to two slices beside a cell that computes, so the time
is about 20 ms · 64 / places. A client that sends one request at a time sees
no difference from 1 place on. Sixteen keeps a burst of 64 under 0.1 s and
leaves an operator's request at most 16 to wait for: 0.1 to 0.6 ms of kernel
time (5 to 34 µs a `list`, 10 to 25 µs a `fork`). Task 2.3 measures the table
again with D2, which may allow fewer.

**Turns.** When a place is free, the next scope that waits sends its oldest
request. A scope is the cell at its root: two `rhizo scope` on one cell, or
many connections to one, are one scope.

**Waiting is not reading.** The thread that reads a client's socket waits for
the place, so the server holds one request for each connection and the rest
stays in the client's socket, then in the client. Nothing is refused for it.

**A place is held until the reply**, not for as long as an `output` streams:
else 16 watches would close the way. An error for a request whose connection
to the kernel ended frees it too, and wakes who waits.

**Late replies.** Today the kernel replies to each request before it takes
the next, so no place is held by a request that merely waits. Of what a scope
may ask, these will be answered late:

- `save`, `save --tree` and `save --with-views` of a cell with a volume, once
  they wait for its commit (`add-volumes` 4.2).
- those and `load`, once a transfer is a step of the run loop
  (`speed-up-snapshot-transfers` 2.2).

`suspend` does not wait for a commit (`add-volumes` D8). Whether a `kill` that
ends a volume's last grant replies before the last commit is for 4.2 to say.

A turn comes only when a place is free, so 16 late replies of one scope would
stop the others. **One scope holds at most 8 of the 16.** Two scopes that both
hold 8 late ones would still stop a third.
Transfers cannot do it: the kernel moves one, lets one of each scope wait,
three at most, and refuses the others at once, so they hold 4 places at most
whatever they take. The `control` step shows it: with 16 loads of two scopes
whose host sends nothing, a third scope's `list` is answered. A change that
adds other late replies has to look at this again.

**The operator** is who sends requests without a scope. They take no place
and wait for no turn. On its way into the kernel's stream such a request
finds the 16 at most, and what other operators' requests are there. Behind
the 16 it waits at most

    16 · r + k · (S + p)

with `r`, `S` and `p` of D2, and `k` the slices cells get meanwhile: one for
each 2 ms of requests, and 16 at most. With `list` and `fork` of one copy and
no cell ready that is the 0.1 to 0.6 ms above; with cells that compute, up to
one slice and one pass more.

**Transfers are not in `r`.** `load`, and `save` where the scope may, move
their bytes in parts (`speed-up-snapshot-transfers` 2.2), whose time counts
as that of requests (D3), and a scoped client's descriptor does not set their
pace (`take-transfers-first`). What such a request does before its first part
and after its last is in `r`. The heaviest of the others may be a `fork` of
1,024 copies; it is not measured, and task 2.3 does it.

**Connections.** `rhizo scope` serves 64 at once. Each costs a thread there
and one in the server. One more gets an error with the reason. A scope that
opens and closes them without end is not bounded by this.

## D6. Metrics

`control.busy_host_wait_us` and `control.busy_scope_wait_us`: the longest a
cell that computes went without the CPU, with 64 requests always on their way
from the operator, past any limit of the server, and from a scope. The first
shows the kernel's rule, the second both. Without a gate at first: on main
their spread is from 2 to 400 ms, and a gate is chosen once the spread with
the rule is known.
