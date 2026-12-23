# Tasks

- [x] 1.1 The peer in the record, checked on decode, and back on `import` (D1, D2); verify `cargo test -p rhizo-net`: `connected_udp_keeps_its_peer_across_suspend` and `a_resumed_peer_is_under_the_policy_of_now` fail without it
- [x] 1.2 Refused sockets in the record, on `import` and in a fork (D3); verify `cargo test -p rhizo-net a_refused_socket_connects_again_after_a_resume`, which fails without it
- [x] 1.3 Format version 21 and its upgrade step, with a recorded version-20 file; verify `cargo test -p rhizo-snapshot`
- [x] 1.4 A datagram socket that cannot bind again stays open (D4); verify `cargo test -p rhizo-net`: `a_datagram_socket_that_loses_its_address_stays_open` and `every_state_of_a_socket_is_saved_readably` fail without it
- [x] 1.5 Older files that hold a reset datagram socket load (D4); verify `cargo test -p rhizo-snapshot a_reset_datagram_socket_is_read_from_older_files_only`, which fails without it
