# Tasks

- [ ] 1.1 Kernel: the check of D1 and D2 before a load fetches, and its
  refusals (D4). Verify: the `control` step loads idle cells through a
  scoped socket under a parent with room for 2, without resuming them: the
  third is refused with the figure, one is killed, and another load
  succeeds; a load whose size passes the parent's free memory is refused
  while its descriptor still holds every byte; a load under a parent
  without limits is refused at once.
- [ ] 1.2 Kernel: the cells waiting for a parent end with it (D5). Verify:
  the `control` step kills a parent for which a cell waits, and `rhizo ps`
  and `rhizo audit tail` show the cell ended.
- [ ] 1.3 Kernel: cells that wait stay when the parent's limits are lowered.
  Verify: the `control` step narrows the parent, sees the cell still listed,
  its resume refused and a new load refused.
