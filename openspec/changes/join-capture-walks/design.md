# Design

## D1. A record holds its page's frame until the page is copied

A page the snapshot refers to has its frame in its record in any case. That of
a page to copy holds the frame too, until the copy puts the page's offset in
the data there. So the records are the list of what is to copy, and a suspend
that copies nothing has no list and no second pass.

**Nobody frees or writes a page between the choice and its copy:**

- The cell is out of the scheduler (`take_cell`) or a template, so none of its
  threads runs on any CPU, and nothing else changes its page tables.
- Its page tables still map the page, so the cell's reference keeps the frame.
  They are freed after the capture.
- A writable page is the cell's alone. A page with more holders is writable in
  no page table, so a holder on another CPU that writes takes a copy first.

It was so before as well: the page was copied in a later walk than the one
that chose it.

## D2. Memory

- The records are written where they stay. The caller has counted the pages,
  so nothing grows when none is copied.
- With pages to copy, their size is known only after the walk. The snapshot
  then grows once, which copies the records written so far. For that moment
  they are there twice: at worst 48 bytes a page, where 27 were set aside
  before. That is 5.25 MiB more for a cell of 1 GiB in 4 KiB pages.
- What follows the pages (files, sockets, handles) gets its room at once only
  up to 16 KiB, set aside for every suspend. More than that would be there
  twice while the snapshot grows.
- The room is set aside before the capture starts, as before, and a suspend
  that does not fit is refused there.
