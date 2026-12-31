# Design

## D1. What counts until the end

A copy keeps a bit for each file, directory and object it got from its template,
in tables of its own, made at its first change. When it copies one of them, the
bit goes, and what it counts for the old one stays counted: there is no place
for it in the list a look goes through. The copy it has then is its own. If it
shares that with a fork and changes it again, that counts until the fork lets
go, as before. So each thing of a template counts once at most, however often
the copy forks or changes it.

A template's own files carry the mark from when it is frozen, and its copies and
their forks take it over. What a copy puts in the place of something it got, or
in a place the template had free, is its own and has no bit.

A cell that joins another domain gets the bits last, once it has copied all it
is to copy: for what others still hold then, which is what templates have or
what is public. So a move that is refused leaves what the cell counts, and what
it gets back, as it was. The bits take of what its limit leaves, which is set
aside for it: with no other memory free it is moved as before. A cell that
shares its tables with a template, there or
ended, takes over the mark instead. A new cell that is placed gets neither: what
new cells start with stays for good, so nothing of it was ever given back. For
the same reason such files get no bit in any cell, and a cell that shares
nothing else, as one that was suspended and resumed, gets no bits at all.

**Rejected:** never to look again, for all cells. A cell that forks often and
changes the same file between two forks would count one more each time.

**Rejected:** a mark in each file's record. It would have to be set in all of a
template's records when it is frozen; the bits are made once, with the tables.

## D2. What it costs

- **Counted:** for each file changed in place 192 bytes and 8 for each block of
  it. For a pipe, its unread bytes and 64, 192 at least. For a directory nothing
  if its names count for the copy from then on, else what its list takes and 64,
  192 at least. A file written anew counts nothing. At most this is what the
  copy would count beside a template that stays, so a limit that is enough there
  is enough.
- **Longer:** until the copy ends or is suspended, which leaves it only files of
  its own, where a look at the limit could take it back before. A copy whose
  template stays, which is the usual case, counts what it did.
- **Taken:** a bit for each file, directory and object, beside the tables: 592
  bytes for 4,445 of them. The copy counts them as part of its tables.
- **Time:** a fork pays nothing. In instructions, a copy's first write to a file
  block, which copies its tables, takes 3,897 where it took 3,631 with 50 files,
  and 40,272 where it took 39,932 with 3,000. Its first write to each further
  file takes 2,236 for 2,129; to a further block of the same file, as many as
  before. A child's start takes 63,103 for 63,000: it asks at its first changes
  whether there are bits.
