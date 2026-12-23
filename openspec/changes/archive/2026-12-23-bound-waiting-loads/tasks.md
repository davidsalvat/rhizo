# Tasks

- [x] 1.1 Kernel: the check of D1 and D2 before a load fetches, and its
  refusals (D4). Verify: the `control` step loads idle cells through a
  scoped socket under a parent with room for 2, without resuming them: the
  third is refused with the figure, one is killed, and another load
  succeeds; a load whose size passes the parent's free memory is refused
  while its descriptor still holds every byte; a load under a parent
  without limits is refused at once; and with loads filling a parent's
  memory limit, a load under a child started since is refused with the
  parent's figure.
- [x] 1.2 Kernel: the cells waiting for a parent end with it (D5). Verify:
  the `control` step kills the parent of a parent for which a cell waits,
  and `rhizo ps` and `rhizo audit tail` show the cell ended.
- [x] 1.3 Kernel: cells that wait stay when the parent's limits are lowered.
  Verify: the `control` step narrows the parent, sees the cell still listed,
  its resume refused and a new load refused.
- [x] 1.4 Kernel: the bound on the rows of ended cells (D6). Verify: the
  `control` step runs a cell that prints and ends in one domain, then in
  another starts and kills over 1,100, some promoted to roots first. The list
  holds 1,024 ended cells, the first cell among them with its status and its
  output and none of the promoted; a client watching one of the others got
  its end; and the audit log has every end.
