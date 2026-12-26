# Tasks: bound-request-looks

## 1. The bound

- [x] 1.1 Stop a look after `SERVE_NS`, at least one request answered.
      Verify: `endless_requests_do_not_hold_the_host` (at most one request of
      a look is done past its time, and the cell that asks little is answered
      within as many looks as there are askers); counts of `child_spawn`,
      `channel_rtt` and `pipe_rtt`.

## 2. Later

- [ ] 2.1 Charge a channel's room where its request is sent, so that the host
      does not wait for the asker's CPU (design D3). Verify: a benchmark of
      requests answered while other CPUs run the askers.
