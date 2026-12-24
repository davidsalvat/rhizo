# Design

## D1. One record before the first byte

Every save is made whole in the VM's memory, checksum included, before the
kernel opens the connection: whole, `--track`, `--since`, `--tree` and
`--with-views`, of a cell or a template. So its size and CRC-32C are known
beforehand, and one record is enough:

```text
saved  save --with-views of cell 7, 73400320 bytes, crc 1a2b3c4d, to 10.0.2.2:40112, scoped to cell 3
```

The text names the cell, as a loaded cell that has not resumed is not yet one
the kernel's audit records can number.

The three places that send a save go through one function, which records,
sees the record out of the VM (D7), and only then connects.

The CRC-32C is the one that every file ends in, so it costs nothing more. It
tells which file a record is of. It proves nothing against someone who
changes the file on purpose: that is the BLAKE2b-512 in `rhizo`'s record.

*Rejected.* A BLAKE2b-512 in the kernel: 1.24 s of CPU time per GiB (built
for the x86_64 kernel target, timed in a process on a Xeon at 2.10 GHz),
beside 0.21 s for the CRC, and a dependency in the kernel. A record only at
the end: a save cut halfway would leave none, and its bytes are out.

## D2. A save cut halfway

The first record stays: it says what was to leave. If the transfer fails, a
second `saved` record follows it:

```text
saved  save of cell 7 cut: at most 1048576 of 73400320 bytes left, crc 1a2b3c4d
```

The figure is what the connection took. Some of it may never have reached the
host, so it is an upper bound; it is 0 if the connection was refused. A save
with one record is complete, or the VM ended during it.

## D3. The file's CRC is not always the kernel's

`rhizo` writes the digest of the base into a diff, and rebuilds a diff before
it loads it, so the file on disk ends in another CRC than the bytes that
crossed. `rhizo`'s own `saved` and `loaded` records therefore gain `crc`, that
of the bytes that crossed. It joins the two records: the kernel's says what
left, `rhizo`'s which file it became. Both show under the kind `saved`;
`rhizo`'s has the file.

## D4. A load

`created` names the size and CRC-32C of the bytes the kernel took, in its
text. No new kind.

## D5. The save right of a scope

`scoped` gains a byte of rights after the root: bit 0 is *save*, the others
are zero and refused. `rhizo scope` writes it from its flag and the client
never sees it. The kernel checks it, not only the relay, as it does the rest
of a scope (design D14 of `add-cell-hierarchy`), and audits a refusal as a
scope denial.

It covers every request that sends a cell's bytes to the host: `save` with
its `track` and `since`, `save --tree` and `save --with-views`, of a cell or of
a template. `freeze` and `fork` stay allowed without it, so a client could
freeze a cell to save the template instead: that save is refused too. The match over
the requests names each kind instead of ending in `_`, so a new request does
not compile until someone decides whether it takes bytes out.

The rest of what a scoped client may ask, by reading the code:

| Request | What it gives |
|---|---|
| `output`, `attach`, and `run` and `fork` that watch | What the cell prints. Reading a cell by design; not covered |
| `input`, `write file`, `signal` | Nothing back. But they can make the cell print what it knows, or replace the program it runs |
| `freeze`, `fork`, `suspend` | Nothing: the bytes stay in the kernel. The template or the suspended cell is saved only with the right |
| `list`, `grants` | Names, limits and use |
| `load` | Bytes in, not out |
| `publish`, `load module`, `modules`, `module requests` | Already refused to a scope |

There is no request that exports a snapshot otherwise: `rhizo snapshot` has
only `upgrade`, which works on a file.

So a scope without the right cannot take a cell's memory, but its holder still
drives the cells: they can be made to print a secret they can read. The
documentation says so. It is no way to keep secrets from whoever runs the
agent.

*Rejected.* The right on by default with a `--no-save`: it protects only an
operator who knows of it. A check in the relay alone: it needs no protocol
change, but the kernel would trust the relay's decoding.

## D6. An older kernel

A frame of protocol 13 cannot say a scope has no save right, so encoding one
is an error. `rhizo scope` without `--save` refuses to start on such a kernel,
saying that it would let the client save. With `--save` it works as today.

`rhizo` speaks a protocol and the one before, so with 14 it no longer speaks
12, whose kernels know no rule that opens the deny floor. What it did for them,
carving the model endpoint out of the floor for every cell, goes. For any
version it does not speak it says which one that is and how to upgrade, and
`rhizo down`, a step of that, now works: until here it was refused as the other
commands were. The power off has no fields and has had the same frame, but for
the version, since the first protocol.

## D7. No record, no save

A save whose record cannot be kept is refused, and nothing leaves: the error
is `Failed`, "the audit log is full: no save goes unrecorded".

Looking at the ring alone is not enough. The kernel empties it into the
control channel's queue after each round of requests, 4 MiB on a vsock, and a
queue that fills resets the connection and loses what it held. With a host
that does not read, the ring would have room, and the record would be lost
after the save. So, in this order:

1. The ring is emptied into the channel, which leaves it room.
2. The save is recorded. If the ring dropped it (cells on other CPUs filled it
   meanwhile, or there is no memory for the ring), the save is refused.
3. The record goes into the channel, and the kernel waits until the device
   has taken all that is queued, at most 1 s: the wait it already does before
   a power off. If that time passes or the connection is gone, the save is
   refused. The serial line has no queue: writing the record waits for the
   host by itself.

A refused save may leave its record behind, if the channel takes it late. It
then says `saved` for bytes that did not leave. The other way round cannot
happen.

**Cost.** While nobody reads the kernel, a save waits up to 1 s, during which
no other request is answered and no cell runs on the boot CPU, and is refused.
Those after it wait 10 ms at most until one's record leaves again, so the VM
stands still for 1 s in all, not for 1 s a save. If the host's server ends, its
connection does too, and the save is refused at once. The operator's are too:
`rhizo save` says why, the cell stays suspended, and the save can be asked
again. With a host that reads,
the wait was 0.4 to 55 us in the median and 0.15 ms at most, for saves of 14 KB
to 17 MB that took 9 ms to 5 s (CI, four VMMs). A cell's output queued before
the save is waited for too: 2.3 MB took up to 47 ms, and the queue holds 4 MiB
at most, so cells alone do not bring a save near 1 s while the host reads at
that rate.

**Can a client stop the operator's saves?** By reading the code, not for
longer than the host does not read:

- Requests are served one at a time and the ring is emptied before each save,
  so what a scoped client causes with its own requests is gone by then.
- `rhizo up`'s server reads the kernel for all clients and never waits for one
  of them: a client that does not read its output loses it.
- Cells on other CPUs can fill the ring only between steps 1 and 2. Since
  `audit-every-refusal`, what they cause gets half of it at most, so the
  save's record has the other half. This change builds on that one.

**The host's disk is full.** The server reads the record, fails to append it
and reads on; the kernel cannot know. `rhizo save` refuses then, as its own
record fails. For a scope, `rhizo scope` checks: the kernel's bytes come to it
first, and before it hands its client any of them it looks for the kernel's
record of this save in the log, by the cell and the address and port of its own
listener. A port can repeat, so it looks only at lines added after it noted the
end of the log, which it does before it sends the kernel the request: an older
record of the same port does not count. It waits at most 1 s.

Meanwhile it holds nothing back in memory: it accepts the kernel's connection
and does not read it, so what waits is in the socket's buffers and the kernel
of the VM stops sending. A large save takes no more memory than a small one.
Without the record the client gets nothing, the save fails with "the audit log
did not take the record", and `rhizo scope` says so on its standard error. The
check is made for each save, so the save at the moment the disk fills is
refused too, and saves work again as soon as an append does.

The line is in the file, not yet synced: a crash of the host within a second
can still lose it.

**What the user sees.** The refusal is a reply like any other: it waits behind
what the server has not read yet, and reaches the client once the server reads
again. Until then `rhizo save` waits. The kernel ends no connection for being
read slowly, only when more than 4 MiB wait for the server; what waited is then
lost, a save asked meanwhile is refused, and the kernel's frames go over the
serial line, which the same server reads. A client that reads slowly holds back
only itself: the server queues for each apart.

**What "left" means.** The record left the VM once the host's side of the
vsock has taken it from the device. It is then in a buffer of the host, and in
the log only once `rhizo up`'s server has read and appended it. A server that
dies in between takes it with it, although the save went on. Who can lose a
record that way:

- A client of `rhizo scope`: none. It gets no byte before the record is in the
  log (below).
- `rhizo save`: its own record is a second line, which it writes to the log by
  itself.
- A client that speaks the protocol on the server's own socket: one save for
  each such client that waits for its replies, as the server appends a record
  before it passes on the reply that follows. One that sends saves without
  waiting has no such bound. While the server does not read, the vsock's
  buffer is the bound: a record and its reply take about 140 bytes, so 256 KiB
  hold about 1,900 saves. While it reads but cannot append, they wait in its
  memory.

The server answering each record once it has appended it would close this. It
needs a new message, and each save would wait for a round trip to the server
and for the append. It is left for later (#666): only the operator reaches that
socket, and the server's death ends the VM's connection, which is not hidden.

*Rejected.* The server refusing the saves of scopes after a failed append: it
lets one through at the moment the disk fills, and the server would have to
keep state for what one look at the log tells. The host confirming each record
to the kernel, in this change: see what "left" means, above.

A line of the log that does not fit is taken back whole, and the hash chain
goes on from the line before it, so `rhizo audit verify` still passes and the
next record can be appended once there is room.
