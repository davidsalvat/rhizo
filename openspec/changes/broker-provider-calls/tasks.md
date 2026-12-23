# Tasks

- [ ] 1.1 A provider's error fails its request only (D2). Verify: with the
  fake API answering 500 once, a host test sees that turn fail, the same
  session answer its next turn, and a second session never notice.
- [ ] 1.2 No lock across a provider call (D1). Verify: with the fake API
  holding one session's answer back, a host test has a turn of another
  session answered first; the scenario "Ten forks on a hosted model" still
  records one cache write; `accel.token_rtt_us` before and after.
