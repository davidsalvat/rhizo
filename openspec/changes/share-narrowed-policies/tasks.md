# Tasks

AArch64 is frozen (#867): the tests run on x86_64.

- [x] 1.1 Memory set aside for each step of a plan, or the request refused (D1). Verify the host test `policies_narrowed_without_room_change_nothing`, which refuses each step in turn, the in-kernel tests `policies_narrowed_without_memory_stay` and `a_cell_with_nothing_left_is_refused` with its audit records, and the counts of `cargo xtask bench --icount-only`
- [ ] 1.2 Cells that share a policy share the narrowed one (D2). Verify a property test against the policies made one by one, and the time of a request over a large subtree
