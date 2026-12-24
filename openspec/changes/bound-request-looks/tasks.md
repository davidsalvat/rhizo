# Tasks: bound-request-looks

## 1. The bound

- [ ] 1.1 Stop a look after `SERVE_NS`, at least one request answered.
      Verify: `endless_requests_do_not_hold_the_host` (its run ends on time,
      and the cell that asks once is answered); counts of `child_spawn`.

## 2. Later

- [ ] 2.1 Charge a channel's room where its request is sent, so that the host
      does not wait for the asker's CPU (design D3). Verify: a benchmark of
      requests answered while other CPUs run the askers.
