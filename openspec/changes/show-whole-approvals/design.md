# Design

## D1. What is shown is what will be used

The request is built in `add_for` where the limits are already raised to the
module's least and the delegated slice added, so the approver sees the figures
that will be charged, not those asked for. `Approval` gains, after `egress`:

| Field | Bytes |
|---|---|
| `digest` | 64 |
| `unsigned` | 1 |
| `limits` (memory, CPU time, sockets, cells) | as `Limits` is encoded |
| `files` | flag, then the module it goes into (empty: the requester) |
| `delegate` | flag, then the policy as `add` carries it |

The policy is the one the child gets, not the bytes the cell sent: its approver
is always the operator (`operator-approves-delegated-adds`). A file-only module
makes no child and takes nothing, so its limits are zero, and an add of one that
delegates is refused (`EINVAL`) before anyone is asked, not after.

`rhizo approvals` prints one block for each add, not a line: a line that wraps
hides its end. What is unlimited is printed as such, and a figure that is not
whole MiB or seconds is printed in bytes or nanoseconds, not rounded.

The label comes from the cell. It is on a row of its own, with line breaks
escaped, and that is not enough: 64 bytes of tabs or of characters that are
escaped fill a row, and the rest of the label would start the next one, where it
can look like a field. So `rhizo` itself breaks such text every 32 characters
and starts each piece under the first, past the names of the fields.

## D2. The kernel compares the whole, the operator names its digest

The operator names the digest of what it saw (the code). The kernel has no
cryptographic digest and needs none for this: the host sends back the encoded
approval, a few KiB at most, and the kernel compares it with the one that waits.
That binds the answer to the same contents as a digest would, and adds no
cryptography to the kernel.

The host makes the code from the approval's number and bytes. `approve` reads
the list again, compares the code, and sends the bytes it was made from. A
difference found by the host or by the kernel (`Error::Invalid`) approves
nothing and leaves the add waiting.

What the add is made from cannot change after that: the kernel keeps the add as
it was asked, and the number of the module's load. A module unloaded and loaded
again, though its name and version are the same, is another load (`ESTALE`), and
a later change of the requester's policy only decides whether the add still fits.

The kernel cannot log a code it does not compute. Its records name the
module's digest (D6), and `rhizo` prints the code it approved.

## D3. 128 bits in the code

The first 16 bytes of a BLAKE2b-512, 32 hexadecimal digits. The requester
chooses the label and the limits, so it can look for two adds with one code: at
64 bits that takes about 2^32 tries, at 128 bits 2^64. On a terminal nobody
types it, as `approve N` shows the add and asks.

## D4. An approval holds once

The waiting add is taken out before its child is made, whatever comes of it. If
the child cannot be made (no memory, `ESTALE`), the approval is spent and the
cell asks again. Nothing is kept that a later add, a copy or a snapshot of the
cell could use. This is so today; the spec now says it and a test holds it.
Once the child was made its label stays taken in the cell, so the very same add
can only come again after an approval that made none.

## D5. A parent answers by number still

A parent reads its requests from a channel of its own, whose numbers are not
used again while the VM runs, and a suspend cancels what waits. It is shown the
new fields, and its answer does not change.

## D6. Audit

`approved` and `refused` records name the first 16 bytes of the module's digest,
as `module-loaded` does. The limits and the policy are in the `created` and
`delegated` records of the child.

## D7. The previous version

With a kernel of version 11 `rhizo` prints what it is told, says what it is not,
and `approve` works by number as before. A code, if given, is still compared by
`rhizo`, with what the list says then.
