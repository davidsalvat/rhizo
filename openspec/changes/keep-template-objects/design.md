# Design

## D1. What is held

While a copy shares the template's tables these are held whole, with what is
open in them (D1 of `keep-template-directories`). When they are taken apart, the
objects that copies share go into a list of their own: pipes with their unread
bytes, event counters, `epoll` instances, and handles opened with `O_PATH`.

A look lets go of the objects at the end of that list which nobody shares, and
of files and directories as before. All its looks together are one at each
object. A copy that joins another domain leaves them to the template, as it does
directories (D3 of `keep-template-directories`).

Nothing else that the tables refer to is ever changed in place: names in a
directory and the paths of symbolic links are replaced whole.

## D2. What it costs

A fork pays nothing. The last copy, at its first change of a pipe or the like,
copies it, as any other copy does, and counts what of the unread bytes fits its
memory limit. The kernel is asked for the rest.
