# Design

Read, not measured, unless a line says so: this change has no code yet.

## The threat

Publishing opens a cell in two directions. **Out:** a cell with egress
`none` can hand what it holds to whoever connects, and any local user and
any program of the host can connect to a loopback port. **In:** whoever
connects speaks to a program that may trust its loopback network, as
databases often do. A web page is a client too: any page open in the
operator's browser can send requests to the port, and with DNS rebinding
(its own name made to point to the port's address) read the answers. The
server carries bytes and does not know HTTP, so only the program in the cell
can refuse those, by checking `Host` and `Origin`. **And the page the cell
serves is itself hostile**: it runs in the operator's browser, next to the
operator's other local services (D2). None of this gives the cell a way to
open a connection: to another cell, to the host or to the outside it reaches
exactly what it reached before.

## D1. The server listens, the kernel connects inside the cell

The server of `rhizo up` listens on the host. For each connection it takes
it asks the kernel to `connect` to the cell's port. The kernel makes a
stream socket in the cell's own loopback network and connects it, with the
calls of `rhizo-net` a cell's `connect` uses. The cell's server accepts a
connection from 127.0.0.1 and an ephemeral port. It works for a program that
listens on 127.0.0.1 and for one on 0.0.0.0, and the cell is not told who
the client is.

**Considered: the network card.** The kernel would listen on it, with QEMU's
`hostfwd` or a rule on the tap device in front. Today `listen` never makes a
listener on the card: a SYN from outside is reset and leaves no state
(`docs/security.md`, "Frames from the network"). That would end for every
cell. QEMU also wants its ports when it starts, and Firecracker and Cloud
Hypervisor would need changes to the host's firewall.

**Considered: a vsock stream per connection.** It would skip the framing and
leave the control channel alone. The kernel's vsock parser holds one
connection today, on purpose; it would hold hundreds. Everything else here
stays the same if it is done later. The metrics of D9 say whether it should.

**Considered: `rhizo run` listening itself.** The port would close with the
terminal, and `--detach` could not have one.

## D2. The address: 127.0.0.2 by default

`--publish [ADDRESS:]HOST:CELL`. Without an address, 127.0.0.2.

Cookies belong to a host, not to a port: "Cookies do not provide isolation
by port" (RFC 6265, section 8.5). On `localhost` or 127.0.0.1 the page of a
hostile cell would read the cookies of the operator's other services there,
those not marked `HttpOnly`, and could set them. Its requests to those
services would count as coming from the same site, so `SameSite` would not
stop them. 127.0.0.2 is another host and another site to a browser. It needs
no set-up on Linux, the only system the server runs on, where all of
127.0.0.0/8 is loopback, and browsers treat it as trustworthy like 127.0.0.1
(W3C Secure Contexts, 3.1), so pages that need that work.

A second reason: under QEMU's user network the gateway the guest sees stands
for the host's 127.0.0.1. A port on 127.0.0.2 is not there at all.

What it costs: `localhost:8080` does not work, which people will try. So
`run` and `ps` print the whole address, and the help says it. Who needs
`localhost`, for a program with the address written into it, writes
`--publish 127.0.0.1:8080:80`. Cells published on the same address share
their cookies with each other: two that must not do so get two addresses,
such as 127.0.0.3. One address per cell by itself was considered: it would
follow the cell's identifier, which changes at each load, so bookmarks would
break and a new cell would get the cookies of an old one.

**The browser on another system.** Who runs this inside WSL 2 has the browser
on Windows. Microsoft documents two ways in, both by `localhost`:

- NAT, the default: `localhostForwarding` says "if ports bound to wildcard or
  localhost in the WSL 2 VM should be connectable from the host via
  localhost:port" ([settings](https://learn.microsoft.com/en-us/windows/wsl/wsl-config)).
- Mirrored: Windows and the VM "can connect to each other using localhost
  (127.0.0.1) as the destination address"
  ([networking](https://learn.microsoft.com/en-us/windows/wsl/networking)).

Neither page says anything of a listener on 127.0.0.2, so we take it as not
reached. **Not verified:** that needs a Windows machine, and so does whether
the form below works. When the server runs under WSL (the kernel's release
names `microsoft`), `run` and `load` print after the address that a browser
on Windows may not reach it, and that `--publish 127.0.0.1:8080:80` is the
form Microsoft documents. It is a hint and not another default: with it the
cell's page shares its cookies with what else Windows opens as `localhost`,
and the message says that too.

**Beyond this host.** An address outside 127.0.0.0/8 (0.0.0.0 among them) is
refused unless the command also has `--publish-beyond-this-host`. Nothing
encrypts or authenticates those connections, and the message says so.

## D3. The port is taken before the cell starts

`run` and `load` first ask the server to listen, then start the cell, then
name the cell to the server, all on one connection. A port in use, one this
user may not take or an address the host does not have fails the command,
and no cell was made. If the client goes before it named a cell, the port
closes. Until the cell is named the server accepts nothing on it.

These requests never reach the kernel: the relay answers them, as it already
refuses `unwatch`. They are two kinds of frame of `rhizo`'s own (`listen` and
`name`, in `cli/src/publish.rs`) and no part of the control protocol. The relay also refuses `connect` and `bytes` from every
client, so that no client can write into another's connection. `rhizo scope`
sends what its clients ask inside `scoped`, where the relay refuses all of
them: a scoped client opens no port of the host. The audit log gets a record
of the server's own when a port is published and when it ends.

**Not over the floor.** Under QEMU a cell whose policy allows it reaches the
host's 127.0.0.1 where `--model`, `--allow` or `--allow-host-port` opened the
floor. A cell published on such an endpoint would pose as the model to the
others. On 127.0.0.1 and beyond loopback the server refuses a port that the
floor opens for any address of the host. A later `run --llm` that names a
published port is the operator's own choice and is not looked at.

**A full queue.** A cell's `connect` to a listener with as many waiting as it
lets is refused, where Linux would have the client try again. For a published
port that would lose requests: a browser opens several connections at once,
and Python's `http.server` lets 5 wait. The kernel says it with a code of its
own, `full`, and keeps no queue and looks at nothing again. The server holds
the client and asks again, under the same number, after 10 ms, 20, 40 and so
on for one second in all; then it closes it. Held, it is one of the 64 of its
cell and the 256 of the VM, and nothing is read from it. A client that resets
ends its tries. One that only ends its side does not: it may have sent its
request whole and wait for the answer, and nothing tells it from one that
closed. Any other answer, for a cell suspended, ended or no longer
listening, closes it at once, as `connect`'s first.

The code is part of version 15 and takes no other number: only the reply to
`connect` has it, which is new in that version, and no released host sends
one. So it is in main before the first release. **A newer host with an older
kernel of version 15** gets `failed`, as for a port nobody listens on, and
closes the client at once, as before this. An older host of version 15 would
read the reply as malformed; there is none that asks for a connection.

## D4. The frames

Version 15. To the kernel:

- `connect {cell, port}`. Its identifier is the connection's number from
  then on. The reply says it is open or why not: no such cell, not running,
  nobody listens, its listener's queue is full, too many, no room in the cell.
- `bytes {connection, taken, end, data}`, at most 16 KiB of data. `taken`
  counts the bytes the server handed to its client since the start,
  wrapping. `end`: none, no more bytes this way, or reset.

From the kernel, `bytes` with the same fields, under the connection's number.

The relay gives every request an identifier of its own and never one that is
in use: `Watches::id` counts up and, after 4,294,967,295 requests, would
return to numbers that may still name a connection, so it learns to skip
those. The kernel does not rely on that: it refuses a `connect` under a
number it has open, whose connection goes on untouched, and under 0, which
its own frames have. It ignores `bytes` for a number it does not have. So a
late frame of a connection that ended reaches no other.

A `bytes` request has no reply, whatever becomes of it: `taken` says all a
reply would. One that sends past its window, or for a direction already
ended, resets its connection, which the kernel says once with a reset under
its number. From then on the number is unknown and nothing answers.

## D5. Windows, and what one connection holds

| Where | What | Bound |
|---|---|---|
| Server, client to cell | read from the client, not sent yet | 16 KiB, read only when the window has room |
| Server, cell to client | not taken by the client | 256 KiB: the kernel sends no more until `taken` moves |
| Kernel, client to cell | the queue of the cell's end | 256 KiB, one of the cell's sockets as any other |
| Kernel, cell to client | the queue of the kernel's end | 256 KiB (`STREAM_BUF`), counted in the cell |

A client that opens a connection and reads nothing holds at most 256 KiB of
the server, and in the kernel at most the 256 KiB of the kernel's end. The
cell pays for those: from `connect` to the close the kernel's end counts as
one socket (`SOCKET_BYTES`) in the cell's memory, and a cell without that
room refuses the connection. After that the cell's own `write` waits, as for
any slow reader.

When a cell exits, nobody pays for what it sent and the host has not had yet.
At most 16 connections of ended cells, 4 MiB, may hold such bytes in the
kernel; the others that do are reset.

At most 64 connections per cell and 256 per VM are open; the server closes
others at once. That is 68 MiB of the server at worst, and 1/8 of the
kernel's sockets with both ends. There is no time limit on a connection that
says nothing: a local user can hold a cell's 64, and stops nobody but those
who want that port. The same goes for one whose cell closed: it is its
client's to end, and keeps its place among the 64 until then, though neither
queue holds anything any more. A limit of time would give a local user who
means harm nothing to overcome, since a silent open connection holds the same
place, and would cut clients that are only slow to close.

The server's queue holds bytes, not the pieces they came in: a cell that
writes a byte at a time makes it hold no more.

The server uses two threads per connection, one per direction. The thread
that reads the kernel never waits for a client: it puts what came in the
connection's queue, which the window bounds.

## D6. Who gets the channel

`bytes` from the kernel goes into the queue to the host under the rule for
the output of cells (change `keep-room-for-the-operator`): only while less
than 2 MiB wait. The other half stays for replies and audit records.

The room is shared **by cell**: all connections of a cell together are one
taker beside the watchers there are, and inside its part they take turns,
starting after the one served last. So a cell with 64 connections that send
without pause gets the same part as a cell with one, and as the watcher of
another cell's output. The scenario of #670 with that load is in the spec:
`list` is answered, the quiet cell's line arrives, the audit records leave.

**What lies ahead of a connection.** Equal parts are not equal shares while
the queue is long. A cell with one connection has one window of 256 KiB, and
gets the next only once its client was told of the last: everything queued
goes first. With 2 MiB ahead, a round trip took 45 ms and more, and the cell
got a ninth to a tenth of what one with 64 connections did. So of
connections' bytes at most 256 KiB wait in the queue; output, replies and
records keep the rest. Measured on KVM, five machines of four processors
with Firecracker and Cloud Hypervisor, 30 runs of each:

| Bound | 64 connections to 1 | `list` meanwhile |
|---|---|---|
| none (2 MiB) | 8.6 to 10.4 | 44 to 103 ms |
| 512 KiB | 1.9 to 3.9 | 13 to 30 ms |
| 256 KiB | 1.0 to 2.1 | 2 to 22 ms |

One busy connection alone is as fast with each, within the runs' spread. 512
KiB does not hold the third the spec asks for in every run.

**From the host.** The window bounds what a client sends before the cell read
it, but not the CPU that reading takes: read to their end, as requests are,
the frames of 64 uploads left another cell of a VM with one CPU 2 to 12 % of
it, and it waited up to a second (task 3.2). So reading them is moving bytes
too, under the rule below.

**How long moving may take.** Moving bytes of cells, either way, is the boot
CPU's work and belongs to no cell's slice. Ports made it a loop: the host
answers what it got with `bytes` frames, and a frame that waits ends the
cells' run before its first slice. Measured on KVM before this rule: up to
32 passes in a row and 607 ms without a cell. Output alone cannot do that,
as the host sends nothing back for it: at most 21 ms beside eight cells that
print without end, 7 ms with the rule.

So a pass is bounded, and so is what follows it (`rhizo_sched::Pace`):

- A pass stops 2 ms after it began, checked after each piece and each cell,
  and the next one starts at the cell where it stopped. It reads first, for
  1 ms at most and the piece it is at, so that the other way has its half.
  Inside a frame it waits 100 µs for more, and goes on where it was in the
  next pass.
- Bytes move again only once cells had the boot CPU for five times what the
  pass took, whatever the length of their slices, or when none is ready
  there, which is asked anew after each slice. While cells want the CPU,
  moving both ways together takes at most a sixth of it. A pass is owed for
  once: those made while no cell was ready are not, or a cell that starts
  after a second of transfer would hold the bytes for five.
- A cell is ready as soon as something it waits for happened. A pass makes
  room in the connections it empties, and so wakes cells: they count before
  the scheduler looked at them. Without that, a pass followed a pass for as
  long as one cell had bytes, and the cells just woken did not run. In the
  CI's debug kernel, on KVM and under TCG on AArch64, 37 of 40 runs gave the
  cell with one connection less than its third, down to a fiftieth, and its
  cell as little as one slice in 2 s. With it, 40 of 40 runs gave at least
  1 to 1.7.
- Requests are answered between slices, as before, and so are frames that
  say how far a client got and carry no data: they free the queue. Only
  cells' bytes wait. (A host that keeps requests on their way still keeps
  cells waiting, as before this change.)
- Frames come in one stream, so the first with data that waits holds what is
  behind it, requests too. That is not a window for each connection: the
  server lets one connection at a time send or wait to, so a request that
  comes to the way to the kernel waits for that one and not for all. Ahead
  of it is then what the way holds: the 256 KiB the kernel lets the host
  send on the vsock, and what the VMM and the host's socket hold. A second
  queue in the kernel would let it pass those too, for a queue more to bound.

Uploads beside a cell that computes, release kernel, one CPU, on KVM: five
machines of two processors, 20 runs of each on each VMM (Firecracker, then
Cloud Hypervisor). The share is what the cell's own clock says it had.

| Uploads | Longest wait before (median, worst) | With the rule | Share with the rule (median) |
|---|---|---|---|
| none | 0.1, 0.5 / 1.9, 2.6 ms | 0.1, 0.4 / 1.8, 3.0 ms | 100 / 100 % |
| 1 | 5.1, 8.2 / 12.9, 20.4 ms | 2.4, 5.6 / 2.7, 8.8 ms | 96 / 95 % |
| 8 | 82, 85 / 111, 156 ms | 4.1, 4.7 / 3.9, 6.8 ms | 89 / 89 % |
| 64 | 701, 711 / 685, 790 ms | 4.4, 4.6 / 4.1, 8.0 ms | 87 / 88 % |

The price is what uploads carry meanwhile: 4.2 MiB/s instead of 6.3 with one,
12 instead of 20 with eight, 19 instead of 24 with 64.

A slice is not cut short for this, so bytes may wait for one slice more than
they have to: in practice moving takes about a ninth. A cell with CPUs of its own (`--cpus`) is not concerned: the
boot CPU is never in a set, and the others never move bytes.

**Who pays.** The time of a pass is CPU time of the cells whose bytes it
moves, as their slices are: it counts for their weight, their cap, their
limit and what `rhizo stats` shows. Else a cell makes the kernel work for it
for free, up to that sixth.

- To the host, a cell pays for its turn of the pass: its connections' bytes
  and its watched output. From the host, for handling its frame and for its
  part, by the frames' sizes, of the time reading them took. What the kernel
  does to find who has something is in no account.
- A read charges each cell once, whatever its frames, and a turn of the pass
  once. The charges are in the time that bounds the pass. None looks through
  the cells that are ready, but for a cell with a limit, found as for any
  other request, and once a period for a cap that is used up.
- What reading a frame that did not come whole took is charged with the rest
  of it. If the connection to the host is replaced meanwhile, nobody pays it.
- The time is given by the boot CPU, so its clock by weight goes on. A
  domain is charged also while it is ahead of that clock: it then waits
  longer, by what its bytes cost. The bound of D6 on passes bounds that too.
- A cell in a run queue keeps its place among its domain's cells until it
  ran, and takes the one its time gives it then. Its domain's place changes
  at once. One past its
  cap runs again in the next period. One past its limit ends with its next
  slice, as for a timer the kernel ran for it.
- A cap holds the cell, not the bytes it sent before: a pass still moves
  those, 256 KiB a connection at most. What a suspended cell is sent is not
  charged.
- A client that sends to a port uses up the cell's time, as it does today
  when the cell reads it. A cell with a limit and a port for anybody is ended
  by them sooner.

## D7. When the kernel looks

The control loop already has a list of cells whose output is watched, and
asks for each whether it has some. A cell with connections is one more entry
of that list, and asks the kernel's ends instead. With no published
connection the list and its test are what they are today: no instruction
more per turn, in the control kernel, and none at all in the others.

`connect` and `bytes` wake the cell through its sockets' wait queues, as a
client inside the cell does. So a cell that sleeps or is parked
(`park-idle-cells`) wakes for them.

**No cost for the others.** No path of a cell's system calls changes.
`cell.loopback_rtt_insns` and `cell.syscall_insns` must be the same before
and after, on both architectures. `control.roundtrip_us` must stay within
its spread.

## D8. Life of the port and of a connection

| What happens | The port | Open connections | New ones |
|---|---|---|---|
| Suspend | stays taken | stay open, parked as today's loopback connections; bytes wait up to the bounds | refused: the cell is not woken |
| Resume | stays | go on, no byte lost | served |
| Loaded, not resumed yet | taken | none | refused |
| Fork, template, copies | the source's | the source's go on; reset in the copy, as today | the source's |
| Save | not in the file | not in the file | |
| Kill, or the cell ends | closes | end after what was sent, or reset if killed | |
| `rhizo down` | closes | reset | |
| The link to the kernel ends | stays taken | all reset, both sides | refused until the server is connected again |

What a suspended cell counts besides its files stays counted and comes back
at its resume, so the kernel's ends of its connections are counted all along,
once.

**A lost link in the middle of a frame.** With `reconnect-the-server` (#686)
the server connects again. A `bytes` that arrived in part is dropped whole:
the decoder of a new connection starts empty, on both sides, and no part of
a frame is ever used. What was sent before may have arrived or not, and
neither side can tell. So the kernel resets every published connection when
the host's connection changes, and the server resets every client: a reset,
never an ordinary end, or a half request would be taken for a whole one.
Nothing is sent again.

**How the server learns of an end.** From the kernel's audit record, which
every end of a cell leaves. If a lost link took that record, the port closes
at the next client, whose `connect` finds no such cell; while the kernel still
keeps the ended cell's row it says "not running", as for a suspended one, and
the port stays, refusing.

**A mark on the cell.** A cell that used the card may hold a secret, so its
template is published for other domains only with `--attest`. A cell gets the
same mark at the first `connect`, since what comes in may be one.

**Without vsock** (QEMU when `/dev/vhost-vsock` cannot be used) `--publish`
is refused before anything starts. The frames would take the serial line,
where each byte stops the VM's CPU. The message says that, and to give this
user access to `/dev/vhost-vsock` and start the VM again.

`load --template --publish` is refused: a template never runs. So is a file of
a subtree, whose cells are several. With a kernel
before version 15, `--publish` fails with the message for old kernels.

## D9. Metrics

Taken with the control kernel, like `control.roundtrip_us`. The host times
the frames of a connection itself: the server of `rhizo up`, its threads and
its client's socket are not in the figures.

- `control.published_rtt_us`: a client connects, sends 100 bytes and reads
  the answer.
- `control.published_down_mib_s` and `control.published_up_mib_s`: 64 MiB
  from the cell, and to it.
- `control.loud_port_wait_us`: the longest a cell that computes for a second
  waits for the CPU beside a connection its cell sends on without pause.

The direction to the cell was the slower one until its bytes were taken from
the vsock a run at a time (D6). These two numbers decide about D1's stream
per connection.

## Later

- **`rhizo port <id>`**, for a cell that runs already or is a copy: the
  requests of D3 without the start, one more to end a port, and what the
  command prints. The kernel needs nothing.
- A connection that resumes a suspended cell. It would let anybody who
  reaches the port spend the VM's memory and CPU, so it wants limits of its
  own.
