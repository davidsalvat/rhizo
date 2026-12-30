# Design

## D1. What is held

This goes past D1 of `keep-template-files`, which held files only. A copy that
changed no file has no tables of its own: it shares the template's. While a
copy does, the kernel holds these tables, and with them every file and
directory. That is one reference, and nothing is walked over at the template's
end.

Once no copy shares the tables, the next look takes them apart: the list of
`keep-template-files` is made then, with the directories in it. From there on a
look lets go of what nobody shares, as before.

The tables hold descriptors, pipes and the like. They go when the tables are
taken apart, which is after the last copy that shared them. Descriptors on
volumes are to go while the volume is attached: a template that has views mounted
does not leave its tables, only the list.

**Rejected:** a copy of the tables in the list. The last copy that shares them
would then change them in place.

## D2. What it costs

A fork pays nothing: it shares the tables as before, and no count is kept. A
copy at its first change copies the tables also if it is the last, as any other
copy does. With a memory limit it needs room for them then.

## D3. Copies that join another domain

They leave to the template what it holds, there or ended, directories too now
(D1 of `copy-files-on-move`). A copy that changed nothing goes on sharing the
template's tables and copies nothing, unless it has views, whose tables are not
held. So does a new cell with the files every cell starts with.

The names in a directory left to a template count at the copy's first change
there, as before. So a copy kept at its parent's end counts what it did, but for
what it shared with its own forks.
