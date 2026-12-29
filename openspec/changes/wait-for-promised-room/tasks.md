# Tasks

- [x] 1. The wait (D1). Verify: the in-kernel tests
  `captured_output_waits_for_a_promise` (fails without the wait) and
  `a_promise_nobody_takes_is_waited_for_once`, on 4 CPUs.
- [x] 2. Room before the first byte (D2). Verify: the host test
  `a_print_says_its_size_first`, the in-kernel test
  `room_not_printed_to_goes_back`, and the areas `isolation` and `handles` on
  4 CPUs with the assertions of D1.
- [x] 3. Real machines. Verify: how many growths are refused with and without
  the change while twelve cells print on a full machine, and how long the
  waits are (run 52435228879, in the design).
- [x] 4. The wait is bounded in every case (D1, D2). Verify: the in-kernel tests
  `a_call_waits_only_as_it_says_its_size`,
  `room_goes_back_only_with_memory_to_spare` and
  `a_wait_ends_while_promises_come_and_go`, on 1 and 4 CPUs.
