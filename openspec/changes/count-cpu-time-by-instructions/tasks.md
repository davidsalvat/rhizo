# Tasks

- [x] 1.1 The step `ktest-icount`, in CI's last part, with the three checks and their figures as they were; verify that it fails with a kernel that loses 2 ms before each slice, and with one that counts nine tenths of each
- [x] 1.2 `a_suspended_cell_keeps_its_time` checks each slice against the cell's quota on every VMM; verify that it fails with one slice in five missing from either count, and passes beside 40 busy loops
- [x] 1.3 `a_part_ends_with_its_time` without its second and `a_cell_that_ended_is_not_counted` over as many parts as it takes on every VMM, both as they were in `ktest-icount`, on 1 and 4 CPUs; verify that a listing that skips a cell fails both steps, that one slow to read a row fails `ktest-icount`, and that they pass beside 12 and 40 busy loops
