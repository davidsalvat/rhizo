# Design

## Context

A whole save or load moves the snapshot file between the host and the
control kernel. As the code stands on `main`:

- **Host side.** `rhizo` (or xtask's control client) listens on TCP on
  the host's tap address. It is given one connection, admitted by the
  request's one-time token.
- **Guest side.** `Host::stream` (`kernel/src/cell/transfer.rs`) connects
  through the virtio-net card with `smoltcp`. It then loops:
  1. `poll_wire` (forced every turn: `wire_due = 0`);
  2. `send` or `recv` on the socket;
  3. `spin_loop` when nothing moved.

  The loop runs inside the control request (`Control::save` and `load`),
  so the scheduler does not run until the last byte.
- **The card.** `crates/rhizo-virtio`:
  - negotiates `VIRTIO_NET_F_MAC` and `VIRTIO_F_VERSION_1` only;
  - has 64 descriptors per queue of 2,048-byte buffers;
  - a frame is at most 1,514 bytes (`max_transmission_unit`), so a TCP
    segment carries at most 1,460 bytes;
  - `smoltcp` computes every checksum in software;
  - a poll hands at most `POLL_FRAMES` (64) received frames to `smoltcp`;
  - every published transmit buffer notifies the device unless it set
    `USED_F_NO_NOTIFY`.
- **The sockets.** TCP sockets on the card have 64 KiB send and receive
  buffers (`TCP_BUF`), and so a window of at most 64 KiB. At 135 MiB/s, a
  64 KiB window allows a round trip of about 0.46 ms. A tap behind
  Firecracker's event loop can plausibly have that round trip, so the
  window is the first suspect. It is not shown yet.
- **Copies per byte, as read in the code (not measured).**
  - A save: the export into a `Vec`, then into `smoltcp`'s send buffer,
    then into the descriptor's buffer, plus one checksum pass.
  - A load: from the descriptor's buffer into the phy's frame, then into
    `smoltcp`'s receive buffer, then into the `Vec`, plus one checksum
    pass. Decoding then copies the pages into frames.

## D1. What is measured, and how

All of it in release builds (`control` feature, with `profile` where
noted), on the `compare` runner class with KVM, at 16 and 128 MiB, beside
the host-side parts the comparison already prints (`file_save_*_us`,
`file_load_*_us`).

| Figure | Where it comes from |
|---|---|
| VM exits by kind and the card's queue events, received and sent frames and bytes | Firecracker's metrics (`--metrics-path`, flushed after each save and load): `vcpu` exits by kind, `net` counts of frames, bytes and queue events |
| Bytes per exit, per transmit notification, per receive interrupt | the above, divided |
| Turns of the loop, turns that moved nothing, polls of the card, frames per poll | counters in `Host::stream` and `wire::poll`, printed by the control kernel with each transfer when built with `profile` |
| Time in `smoltcp`, in the copies, in the checksums, in the loop's spins | `cost` parts (`Part::Net` and new parts for copy and checksum), with `profile` |
| The negotiated features, MTU, the window the guest advertises, its scale | the card's features printed once; the host's `ss -tin` on the connection while it runs (`rcv_space`, `snd_wnd`, `rtt`, `cwnd`, `mss`) |
| How long other cells wait | a cell that wakes every 1 ms during the transfer, and its largest wait |

These figures and the conclusion go into this design as D2 before any
choice. They cost one `compare`-shaped dispatch, which the coordinator
schedules.

## D2. Findings

To be filled from the run in D1. What the code already shows:

- **No offloads:** every segment is at most 1,460 bytes and checksummed
  by the CPU. 128 MiB is about 92,000 segments each way.
- **A 64 KiB window**, from the socket buffers.
- **No cell runs during a transfer.** This is a fault whatever the rate:
  at 135 MiB/s, a 128 MiB save stops the others for about 1 s, against a
  bound of 5 ms.

## D3. Options, to be chosen with D2's figures

| Option | Expected | What it costs |
|---|---|---|
| **A. TCP with larger buffers and windows** (window scaling, buffers of 1 to 4 MiB counted against the kernel's memory) | If the window limits, the rate grows with it until the next limit (copies, frames per poll). Estimate: 2 to 4 times | Memory per transfer, counted. Nothing changes for the peer |
| **B. A. plus the card's offloads** (`CSUM`, `GUEST_CSUM`, `HOST_TSO4`, `GUEST_TSO4`, `MRG_RXBUF`): 64 KiB segments, no checksums in software | Ten times fewer frames and notifications. Estimate: several times A, if exits limit | `smoltcp` does not segment for TSO itself: a send path that hands it large segments. Offloads trust the host's checksums on receive, the same host as today |
| **C. The bytes over vsock**, on the channel the control requests already use (a second port, or the control stream itself) | No IP, TCP or checksums in the guest; the virtio-vsock credit window instead. Estimate: limited by copies and the credit window | Control protocol change (version reserved first). Removes the host network and the token connection from saves and loads. A VM without a network card could then save and load |
| **D. A load that answers early:** the cell resumes once its records arrive, its pages fetched on first touch or in the background | The first answer in the time of the records and the pages it reads, as Firecracker's restore | A file's CRC32C is checked only at its end, so each page needs its own verification before use: a hash per page in the records, checked before the page is mapped. A cut transfer must kill the cell and leave nothing. It changes the snapshot format and the load protocol |

Every option keeps the conditions of the proposal:
- **Other cells run.** The transfer becomes a step of the run loop
  (like the disk's `poll_disk`), not a loop inside the request. Other
  cells wait at most 5 ms.
- **Memory is counted:** buffers and the file in flight.
- **The peer stays untrusted:** the token, the bounds on received bytes,
  the minimum rate.
- **A cut transfer leaves nothing:** no cell, no frames.

Making the transfer a step of the run loop is needed by every option, so
it comes first.

## D4. Metric

`cell.save_mib_s/rhizo/<vmm>` and `cell.load_mib_s/rhizo/<vmm>`: a whole
save and a whole load of the comparison's agent with 32 MiB of state, from
the request to the reply as the host times it. The median of 7, in
`cargo xtask bench`, run by the control kernel on VMMs with a network
card (or a socket device, under C). A rate is better when higher: the gate
compares it the other way round.

## D5. Transfers in parts (task 2.2)

A save or a load opens one transfer, and its reply waits for the end of
that transfer. The control kernel's loop moves the bytes in parts, one
part each turn. Between two parts it answers other requests and runs
cells.

- **One rule of pace,** that of `requests-leave-the-cpu` (its D2).
  Requests and parts spend the same 2 ms (`rhizo_sched::Turn`). Once those
  2 ms are spent, cells that want the CPU run for one slice before the
  next part. While no cell wants the CPU, parts go on without a limit.
  Beside busy cells the transfer therefore gets about a sixth of the
  time, and its rate drops accordingly.
- **Other CPUs go on.** They run cells only while the boot CPU is in the
  scheduler's run: parts moved between two runs stop them all, and one
  computing cell cost a VM of 2 CPUs as much as one of 1. So while a cell is
  ready and there is a second CPU, the parts move in the run's stop
  condition, where operations on cells already happen
  (`host-ops-per-cell` D1). The boot CPU first gives the cells it left to a
  CPU that idles. If none still wants the boot CPU, the part takes its 2 ms
  and counts as time the cells ran, so requests get their turn; if one does,
  the rule above holds. The part comes before what may end the run: a
  cell's watched output ends one as often as a slice ends.
- **A waiting transfer holds nothing.** A save or load asked while
  another moves waits in a queue. Its checks, export, memory reservation
  and record all happen when it starts. So a save's file is the cell as
  it was at that start. A cell killed, resumed or forked between two
  parts does not change the file. A cell gone before the start gets the
  ordinary refusal, and so does a load whose parent ended while it
  waited.
- **The queue is bounded and fair.** It holds at most 4 transfers, and
  at most one per scope. The operator's transfers go before scoped ones,
  and each group keeps the order the transfers came in. A transfer asked
  past the bound is refused at once (`Full`). A waiting request is one
  decoded frame, so its size is bounded by the largest frame.
- **A load is asked again at its end,** whole, with its bytes in hand.
  The scope that asked is checked again, and so are the parent, its room
  and the bound cells. If any of them ended meanwhile, the load is
  refused and nothing is kept. The check at the end records only a
  refusal, so a scoped load leaves one `scoped` record.
- **A save allowed at its start finishes,** since its bytes are of that
  moment.
- **The memory a load holds** is reserved at its start against what
  cells may take (`cells_may_take`). It never comes from what is set
  aside for cells with a limit, nor from the kernel's reserve. Every way
  out drops it: a cut, a stall, a refusal, an ended connection, a power
  off.
- **The kernel counts one client per connection.** If the host's vsock
  connection changes, the transfer in progress is cut and the queue is
  emptied, since their replies would be lost with that connection. A cut
  save is recorded.
- **A client that leaves while its transfer waits:** its listener on the
  host is gone, so the transfer fails at its first connect when its turn
  comes, without waiting for a time limit.
- **The minimum rate is counted over each MiB:** a transfer fails once
  10 s pass without 1 MiB moving, however fast it started.

**Still one hold.** The export at the start of a save (cut in D7), and `load` or
`load_tree` at the end of a load, each still run inside one request.

Measured on `compare`'s rows (`file_save_until_connect_us`, which holds
the export and the record, and `file_load_until_reply_us`, which holds
`load`), at 128 MiB under KVM before this change: about 19.5 ms and 18
ms. Both pass 5 ms, so each is a task of its own (3.1, 3.2), not cut
here. The rate beside a busy cell and the longest wait of that cell are
the breakdown lines `file_save_busy_us`, `file_load_busy_us`,
`file_save_cell_wait_us` and `file_load_cell_wait_us`.

One transfer moves at a time, and how long it lasts depends on the host at
its other end: only the minimum rate ends it. Other saves and loads wait
that long. Cells do not.

## D6. A load's file is read in parts (task 3.2)

Today a file comes into one run of memory. Its end then decodes it whole
in one request, with its pages still in the kernel's heap, and the resume
copies them into frames. From this change on the file comes in pieces of
256 KiB, its pages move into frames while cells run, and the request at the
end gets a snapshot that is ready.

**What a step does at most.** The parts of a load go on after its last
byte, at the pace of D5. A step copies or sums at most 256 KiB, whatever
it copies: page records, sections, 4 KiB pages, or a piece of a 2 MiB page.
A 2 MiB page is never copied in one step, since frames that the host has
not backed yet take several times longer.

| Step | Work at most |
|---|---|
| Bytes come | what the socket holds; the checksum is taken as they come |
| Records and sections are put together | 256 KiB |
| Records and sections are checked | one step: grows with the pages' records and the files, not with the pages' contents |
| Pages move into frames | 256 KiB |
| No run of frames is free for a 2 MiB page: it and all that follow become 512 of 4 KiB each | one step a load, or a member of a bundle: its records and sections move once, as many bytes as when they were put together |
| A load that ended gives its memory back | 64 pieces or 4,096 frames |
| The load is asked again | as today, without decoding |

The check is the step that may still be too long. It is measured with the
CPython cell, which has thousands of files, and so is the end of a template's
and a subtree's load, which maps every page. What passes 5 ms is
cut in a pull request of its own.

**Nothing is read before the checksum.** No byte of the file is looked at,
its header included, before the checksum of all of it was right. This
changes the scenario "Refused files": a file whose header alone was changed
is refused as damaged, not as one of another architecture. The host's tools,
which decode a file whole, still look at the header first.

**Who holds the memory.** The transfer alone, between any two steps. No
table of cells, templates or modules names the load, so no cell and no other
request can reach it.

- A piece goes back as soon as all it holds is in its place.
- A frame is written into its page's record when it is taken, before it is
  filled. Whatever ends the load finds it there and gives it back once.
- A frame not filled yet may hold what its last owner left. Nobody can map
  it: the snapshot leaves the transfer only once every page is whole.

**Memory.** A load is admitted at its start for the size of its file, as
today. While pages move, the pieces and the frames together hold the file's
size and at most one piece, one step and the 2 MiB page at hand more. Its
records and sections, copied out of the pieces and checked, come on top. Each
step asks `cells_may_take` for what it takes, so it never uses what is set
aside for cells with a limit, nor the kernel's reserve.

**If memory runs out half way.** The memory a piece gives back can go to a
cell that runs. If a step is then refused, the load ends with `NoMemory`, as
one refused at its start. No cell ends for it, and nothing of the load
stays. A 2 MiB page with no free run of frames goes into 512 frames of
4 KiB, as a resume maps it.

**A load that ends early** (cut by the host, stalled, malformed, short of
memory, refused when it is asked again) keeps nothing. Its pieces and frames
go back in steps as well. Then the reply is sent, so that a request made
after it finds the memory free, and the next transfer starts. A power off
gives them back at once.

**Limits and domains.** The rules of `count-inherited-memory` hold without
a new case:

- **While it is read** its frames count for no cell, like the file's bytes
  today. They are the host's request, admitted above.
- **They have no meter.** No fork shares them, so the snapshot is no member
  of a family (its D2).
- **At the resume** all its pages count against the cell's limit, as today.
  Those already in frames are left out of what the limit sets aside, as for
  a cell suspended here (its D6, `Meter::expect`). So a limit admits and
  refuses the same loads as before.
- **Their domain is none**, 0, until the resume gives them the cell's.
  `Host::moved` then keeps every frame the snapshot alone holds and copies
  none. Between the two nobody else can hold one.
- A template's pages become the host's as those of any template (its D3).

**Read in one piece as before:** a diff, whose pages stay in its bytes and
whose base pages are its module's; and a file of the previous version,
which its upgrade moves whole. Their bytes are put together in steps, but
the upgrade is one hold. `rhizo snapshot upgrade` on the host avoids it.

**One decoder.** `Snapshot::from_bytes` and the reader in parts check a file
with the same code, given the records and sections and how many bytes of
pages lie between them. The host's tools keep using `from_bytes`.

The save (task 3.1) is D7.

## D7. A save sends the cell's own pages (task 3.1)

Today a save lays the whole file out in one new buffer, sums it, waits for
its record to leave the VM and connects, all in one request. The buffer is
as large as the cell. Where the host does not back that memory yet, backing it
takes most of the time: at 128 MiB a save connects after 363 to 387 ms the
first time in a VM, and after 35 ms where an earlier save left its memory
backed (Firecracker, EPYC 7763). From this change on there is no such buffer.

**The file is read from the snapshot, twice.** A cursor gives the file's
bytes from any place on: the head, the page records and the last sections,
which it holds, then each page from its frame, then the file section. The
first pass takes the checksum, in steps. The record that names it is written
and leaves. Only then the save connects, and the second pass sends, each page
from its frame into the socket. Both passes read the same bytes, because
nothing below changes them. The second one checks it: it takes the checksum
again as the bytes go, and compares before the last four leave. If they
differ, the save fails and says so, and the host never has a whole file.
Without that, only a load would find it, perhaps once the cell is gone. What
it costs over 128 MiB is measured with the kernel's saves.

**One moment of the cell.** At its start the save takes a copy of the head,
the records and the small sections, with the marks and identifiers of a
tracked or diff save, and shares the file section and pages kept in the heap.
The frames are the suspended snapshot's, which nobody writes.

**Who holds the frames.** While the cell stays suspended, its snapshot does,
as today: the save is no holder (D2 of `count-inherited-memory`). Two things
end that.

- **The cell is killed**, or ends with its parent. The save is given the
  snapshot itself. No frame is counted again, so it is one move whatever the
  cell's size.
- **The cell is resumed.** The save keeps the snapshot. The cell resumes from
  a second one, which refers to the same frames: one more count for each, and
  both snapshots are members of one family (`Meter::second`, or `Meter::pair`
  for a cell of none). The file section stays with the save, and the resume
  decodes the cell's files from there. If the resume is refused, the second
  snapshot goes and the cell has the first again.

| Meanwhile the cell is | What happens | What `rhizo` sees |
|---|---|---|
| listed, given a new limit | nothing: the limit counts the snapshot's pages, as today | as today |
| resumed | it gets the second snapshot; its first write to a page the save still holds copies it, out of the pot | at once, as today |
| forked or frozen | only a running cell can be, so it was resumed before | as today |
| killed, or ended with its parent | the save has the snapshot until it ends | at once; its limit is its parent's again; `rhizo stats` counts the pages with the snapshots until the save ends |
| saved again | waits in the queue (D5) | as today |
| moved to another domain and then resumed | the pages that only the save holds as well stay: a save is no cell. Those it shares with a fork of its old domain are copied, as today | as today |

A template's save has a snapshot of its own from its start.

**What is set aside.** A cell resumed meanwhile may write every page, and
each write then takes a frame. The save sets that many aside when it is
asked, before its first pass, or is refused: a frame for each it refers to,
and one more for each 2 MiB page (the table that splits it). It is a promise,
not memory touched. Pages that are the host's (an executable's, a published
template's) count for nothing, since they are copied out of the cell's own
limit as today. The promise ends with whatever comes first:

| | Then |
|---|---|
| The cell is resumed | it is the family's pot, and goes down as the pages are copied or given back |
| The cell is killed | given back: nobody writes those pages any more |
| The file is sent; its host is gone or too slow; the record is not kept; the memory for a copy of the records is refused | given back before the reply |
| The kernel shuts down | nothing to do |

**If a resume does not get its second snapshot.** That takes the records'
size of memory, and room in each frame's count (32 bits). Short of either, the save ends and says why, and the
cell goes on from its only snapshot. It is never the resume that is refused.

**Who can write a frame while the save reads it.** Only a holder that is
alone, and from the second snapshot on nobody is:

| Who | What makes it copy first |
|---|---|
| The cell, after a resume | the page is mapped read-only and copy-on-write while it has another holder (`Lazy`, the write fault) |
| The kernel, for a system call or a signal's frame | the same: its writes to user memory go through the same check and fault |
| A page made writable, mapped again, or written and run | the mapping is new, or keeps its copy-on-write mark |
| A page marked to be wiped | wiped in the copy, as for a fork |
| The model's KV pages | left out of the second snapshot before the cell runs; put there only at a suspend, in new frames |
| File blocks | the save reads the encoded file section, which nobody changes |
| Pages kept in the heap | each snapshot has its own copy |

An in-kernel test does each of these between two steps of the first pass, and
again between the two passes, and compares the file with one saved whole.

**What stays after a kill.** The pages the save reads, until it ends. Then
they are free frames as any other. A frame is filled before another cell can
map it: zeroed (`NewSpace` in `rhizo-cell`'s `space.rs`, and the fault path)
or written over whole by the page it is taken for.

**The end.** All frames the save holds go back in steps, however it ends. The
reply does not wait for them; the next transfer does.

**The record** is written before the connection, with the same text. The
wait for it to leave becomes a step that looks and returns, with the limits
of today (`FINISH_NS`, `STUCK_NS`), so cells run meanwhile. Until it left, no
output of cells and no other request goes ahead of it in the queue: cells that
print cannot keep a save from being recorded.

**What a step does at most.**

| Step | Work at most |
|---|---|
| Start | one step: a copy of the records, 24 bytes a page, and a look at each frame's count |
| A resume meanwhile | one step: the same copy, and one more count for each frame |
| A kill meanwhile | one move |
| The checksum | 256 KiB |
| The record leaves | one look |
| Bytes go | what the socket takes, 256 KiB at most |
| The end gives frames back | 4,096 frames |

The metrics are `file_save_cell_wait_us` at 128 MiB, for all steps
beside a cell that computes, and the longest step of a save of the CPython
cell, for the first row: thousands of files, pages of 4 KiB. Both should be
under 5 ms. The second is. The first is in the median, but not in every round
(task 3.1e). `file_save_until_connect_us` now holds the whole first pass, which runs
in steps. It must be no worse than main's in paired rounds, also against the first save
of a VM, whose buffer the host has to back. The whole save and
`file_save_busy_us` pay for the second reading, a small part of the save. That
is accepted: a file is never sent under a checksum that is not of what was
sent.

**The first load after a save costs more.** Main's save left its buffer, memory
the host had backed, and the next load took it. Now that load takes memory the
host has to back first, 220 to 280 ms at 128 MiB. Later loads cost the same as
before.

**A known limit.** A load reads two kinds of file in one piece (D6), a diff
and one of the previous version. The cell of such a file has pages in the
kernel's heap until its first resume. That resume, during a save, copies them
all in one step.

**Not in the first step of this task,** each one hold until its own pull
request: a subtree's file, whose members are laid out one after the other,
and `--with-views`, which decodes a first export to change it.

**Considered.**

- **A buffer filled in steps:** the smaller change, but it needs the same
  separation, touches as much new memory as the cell holds, and copies each
  page twice.
- **The checksum taken while sending:** one pass, but the record would name
  it only after the bytes had left.
- **The cell refused until the save ends:** a slow host would then decide
  when a cell may run.
- **The save takes the references, at a kill too:** the same walk over every
  frame in a kill as in a resume, for a snapshot that is dropped right after.
- **The save a member from its start:** every saved cell would stay in a
  family for the rest of its life, and pay for it at each copied page.

## D8. The card is told once for many buffers (task 3.1e)

Telling the card of a buffer is an exit of the VM. The driver did it for every
frame sent and every buffer given back, and that, not the copies, was most of
the time of a poll beside a save.

**When it is told.** At the 16th buffer of a queue, and at the end of every use
of the card. The second is in one place: all sending and receiving goes through
`smoltcp`'s view of the card (`Phy`), and dropping that tells the card of what
is left. So a poll that ends early, meets a full queue or serves a connection
that is cut needs no care of its own, and no CPU idles or enters a cell with a
frame the card does not know of. A lone frame waits for the end of its poll,
not for 15 more.

**No frame is lost to a card that asks not to be told.** The driver shows the
index of what it published, then a full barrier, then reads the card's
`NO_NOTIFY`, once per telling. The card takes `NO_NOTIFY` back before it looks
at the index a last time. So if the driver still reads it, the card's last look
comes after the index was shown. What is published after that read goes through
a telling of its own, with its own read.

**Why 16.** Main, 8, 16 and 32 were run in turn under KVM on six machines
(four EPYC 7763, Xeon 8370C and 6975P-C; agent of 128 MiB; the lowest and the
highest of the machines' medians):

| | Main | 8 | 16 | 32 |
|---|---|---|---|---|
| Bytes of a save, ms | 1,125 to 1,505 | 375 to 757 | 359 to 738 | 364 to 717 |
| Save beside a cell that computes, s | 10.1 to 12.3 | 3.7 to 6.9 | 3.6 to 7.2 | 3.8 to 7.2 |
| Bytes of a load, ms | 859 to 1,148 | 326 to 389 | 257 to 372 | 226 to 378 |
| Load beside a cell that computes, s | 9.9 to 12.1 | 4.9 to 6.4 | 4.4 to 6.0 | 4.4 to 5.5 |
| Longest wait beside a save, ms | 2.8 to 3.1 | 2.2 | 2.1 to 2.2 | 2.1 to 2.2 |

8 is behind on loads on every machine. 32 is ahead on loads beside a cell, by
1 to 9 %, and behind on saves beside one on five of the six. There is little
left past 16: a save of 128 MiB told the card 136,000 times before and 12,000
now, a load 98,000 and 13,000. Showing the index at each buffer, and only
telling at the 16th, gave the same figures, so the index is shown with the
telling.

**The other queues are as they were:** the socket, the disk and the balloon
tell the device at each publish, as each of theirs is waited for.
