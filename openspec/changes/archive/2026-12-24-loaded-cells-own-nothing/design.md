# Design

## D1. A parked socket belongs to the cell that parked it

`Net` keeps, with each parked socket, the cell that parked it, given by the
caller of `export`. The socket's own network does not say it: an endpoint
is made during a call, which may be another cell's.

- `adopt(record, owner, net)` is the only function that hands a parked
  socket over. It finds it by key, boot and owner, resets it if it is a
  connection the owner's policy does not allow, and moves it, with the
  connections waiting on it, into the resumed cell's network. The policy
  and budget rows are renamed right after, by `rename_network`, before the
  cell runs, so the check is against the owner's row.
- `import(record, net)` makes a socket anew and never looks at what is
  parked.
- `unpark(owner)` closes what `owner` parked, without reading records.

The kernel calls `adopt` only for a cell it holds suspended, which is what
`restore` already decides to give handles and views back; everything else
calls `import`.

Alternatives that lost:

- Only filter in the kernel (as endpoints were, by type): a check the file
  can influence, repeated by each caller. That is the bug.
- Strip the key when saving: files written before, or by others, still
  carry one. The reader is the side to close.
- Sign the files: says who wrote a file, not what it may name.

## D2. Bytes name no parked socket

`Snapshot::sockets` drops the park of every record when the snapshot came
from bytes. With D1 nothing would answer to it anyway; without it, any
later reader of the records (a bundle of a loaded cell looks up endpoints)
would have to remember. The decoder still checks the field, and the format
does not change.

The key stays unguessable (finding S15), a second line behind the owner.

## D3. Cost

An owner comparison per socket taken back. A cell without sockets does not
reach any of this, on resume, fork or end.
