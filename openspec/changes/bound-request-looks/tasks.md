# Tasks: bound-request-looks

## 1. The bound

- [x] 1.1 Stop a look after `SERVE_NS`, at least one request answered.
      Verify: `endless_requests_do_not_hold_the_host` (at most one request of
      a look is done past its time, and the cell that asks little is answered
      within as many looks as there are askers); counts of `child_spawn`,
      `channel_rtt` and `pipe_rtt`.

## 2. Later

- Not done: 2.1, charging a channel's room where its request is sent, so that
  the host does not wait for the asker's CPU (design D3). It was built and
  measured (#765): the host's wait shows only in the test build. In release
  builds there is no gain, which rule 7 asks for:

  | Requests from other CPUs | main | with it |
  |---|---|---|
  | EPYC 9V74, release | 8,768 to 10,496/s, p99 52 to 54 µs | 8,192 to 10,496/s, p99 52 to 53 µs |
  | Xeon 6975P-C, release | 8,896 to 9,984/s, p99 48 to 49 µs | 9,276 to 10,154/s, p99 48 µs |
  | EPYC 9V74, test build | 822 to 1,614/s, p99 4.0 to 9.8 ms | 11,082 to 12,974/s, p99 87 to 92 µs |
  | Xeon 6975P-C, test build | 694 to 812/s, p99 12.2 to 15.9 ms | 15,354 to 15,744/s, p99 73 to 81 µs |
