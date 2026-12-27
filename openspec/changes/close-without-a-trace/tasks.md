# Tasks

- [x] 1.1 The interval. Verify: the host test
  `a_connection_that_waits_for_its_peer_to_close_is_polled_seldom` fails with
  one interval for both; the in-kernel tests pass, among them
  `a_request_of_nobody_waits_quietly`.
- [x] 1.2 The peers. Verify: the host tests `a_peer_given_up_is_told` and
  `ports_of_connections_that_gave_way_are_not_drawn_again` fail before and
  pass after; the in-kernel tests pass.
