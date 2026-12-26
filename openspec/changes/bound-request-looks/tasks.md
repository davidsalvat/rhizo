# Tasks: bound-request-looks

## 1. The bound

- [x] 1.1 Stop a look after `SERVE_NS`, at least one request answered.
      Verify: `endless_requests_do_not_hold_the_host` (at most one request of
      a look is done past its time, and the cell that asks little is answered
      within as many looks as there are askers); counts of `child_spawn`,
      `channel_rtt` and `pipe_rtt`.

## 2. Later

- [x] 2.1 Wait for a claimed cell without the lock (D4). Verify:
      `a_cell_that_ends_as_the_host_waits_for_it`, the other tests of host
      operations on several CPUs, `cell.host_wait_us` on KVM before and
      after, counts of `switch`, `pipe_rtt` and the crowded paths.

Dropped: charging a channel's room where its request is sent. The waits it was
to remove came from the lock; what is left is in D4.
