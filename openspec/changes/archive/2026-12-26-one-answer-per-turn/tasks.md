# Tasks

- [x] 1.1 A test of today's loss: five turns for the longest answer, sent
  before the first is read (`every_answer_arrives_whole`). Verify: without
  the change its cell waits for ever
- [x] 1.2 Turns taken when they are sent (D1, D3). Verify: the in-kernel
  tests of the scenarios, on one CPU and on four, and the host test of the
  gate (`a_turn_is_taken_once_its_answer_fits`)
- [x] 1.3 The turn behind an answered one goes in the same look (D2).
  Verify: the looks at the card for 64 queued turns, before and after;
  `accel.look_insns` level
- [x] 1.4 The false sentence in the design of `add-accelerators` corrected
