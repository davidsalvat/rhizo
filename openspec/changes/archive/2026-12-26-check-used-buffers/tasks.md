# Tasks

- [x] 1.1 `Queue::in_flight`, `take_entry` and the four drivers through it (D1, D2); verify `cargo test -p rhizo-virtio`
- [x] 1.2 Host tests, failing before: `entries_that_name_no_buffer_in_flight_are_passed_over`, `a_report_is_answered_by_its_own_buffer_only`, and the changed part of `a_hostile_device_cannot_overrun_buffers`; verify `cargo test -p rhizo-virtio`
- [x] 1.3 The kernel still boots, sends and receives on every VMM; verify CI
