# Design

## D1. One record before the first byte

Every save is made whole in the VM's memory, checksum included, before the
kernel opens the connection: whole, `--track`, `--since`, `--tree` and
`--with-views`, of a cell or a template. So its size and CRC-32C are known
beforehand, and one record is enough:

```text
saved  cell 7  save --with-views of 73400320 bytes, crc 1a2b3c4d, to 10.0.2.2:40112, scoped to cell 3
```

The three places that send a save go through one function, which records,
sends what the ring holds over the control channel, and only then connects.
A VM that dies during the transfer has then already sent the record, though
the host may not have read it.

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
saved  cell 7  save cut: at most 1048576 of 73400320 bytes left, crc 1a2b3c4d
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
its `track` and `since`, `save --tree` and `save --with-views`. The match over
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
