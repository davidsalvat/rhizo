# Design

## D1. One place counts

Every change the kernel makes to a live cell's files goes through
`change_with`. It now looks at the bytes of names and of links' targets before
and after (`names`, numbers the tables keep) and counts the difference. So an entry taken away is
given back without a rule of its own, and a change that fails counts nothing.

What a view brings of file data is not counted here: its blocks are the
owner's, shared.

## D2. Who is refused

| Entry | Asked by | Past the limit |
|---|---|---|
| `cell/<label>` of a child or module made | the cell | refused (`ENOMEM`), the child goes |
| `chan/<label>` of a module, `approvals` | the cell | refused (`ENOMEM`) |
| `chan/`, `cell/` of a handle derived | the cell | refused (`ENOMEM`) |
| those a new child is given, its `kernel` | its parent | the child does not fit its limit: refused (`ENOMEM`) |
| a file-only module's names | the cell | refused (`ENOMEM`) |
| the same, into its module children | the cell | counted for the child, not refused |
| `cell/`, `chan/`, `accel/`, `kernel`, views, by the host | the host | counted, not refused |
| `inbox`, `generation` | nobody: every cell has them | counted as the names a cell starts with |

What is refused is looked at before the change: whether the limit has room for
what the entry adds. Then it is made and counted as any other (D1).

An entry of the host's is never refused itself. But a copy has not counted yet
what it inherited, and does so with the first changes to its files, whoever
makes them: a grant to a copy whose limit has no room for that part is refused
(`NoMemory`), as its own change would be. This is as it was.

A cell brought past its limit by the host keeps what it has and gets nothing
more until it is below it. It is not ended for it.

A refused child was made and not run yet when its parent's entry is refused:
it is let go of whole, as when any later step refuses it.

## D3. Copies, a suspend, a move

A copy inherits the names of its source and counts them all once it changes
its files, those the kernel replaced in it before it ran too. A suspended
cell's record keeps the count, and a move changes none of it.

A cell loaded from bytes holds no handles; what it is bound to counts as the
host's, once: with its files where it is bound as it loads.

## D4. An entry stays when its child ends

As today: the entry is the cell's to unlink, and its room comes back then.
