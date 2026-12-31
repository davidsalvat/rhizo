# Tasks: count-ends

- [x] 1.1 The end applied to the tree at the cost of the parent, whole and by
  parts (D1 to D3). Verify: in-kernel test `an_end_is_paid_by_the_parent` on 1 and
  4 CPUs, for a child past its CPU time, a kill and an end by parts, none of which
  passes without its charge; a root's end charges no other cell.
- [x] 1.2 The time to free, on whatever CPU (D1). Verify: the same test with the
  freeing made long; the counts of D4, and an end's time on real machines.
