# Tasks

AArch64 is frozen (#867): the tests run on x86_64.

- [x] 1.1 Memory set aside for each step of a plan, or the request refused (D1). Verify the host test `policies_narrowed_without_room_change_nothing`, which refuses each step in turn, the in-kernel tests `policies_narrowed_without_memory_stay` and `a_cell_with_nothing_left_is_refused` with its audit records, and the counts of `cargo xtask bench --icount-only`
- [x] 1.2 Cells that share a policy share the narrowed one (D2). Verify the host test `cells_that_share_a_policy_share_the_narrowed_one`, the property test `narrowed_together_as_one_by_one`, the in-kernel test `a_request_over_a_crowd_is_refused_whole`, and the counts of `cargo xtask bench --icount-only`
- [x] 1.3 The networks of a subtree get their policies in one pass, those whose policy changed only (D3). Verify the host tests `networks_narrowed_together_are_as_narrowed_alone`, `closing_connections_follow_the_policy` and `cells_that_share_a_policy_share_the_narrowed_one`, the in-kernel test `networks_follow_the_tree_while_cells_end`, and the metrics `net.narrow_500_insns` and `net.narrow_4000_insns`, which grow with the networks and not with their square
- [x] 1.4 The CPU cap in the cell's node, and the room for what a walk promotes asked for first (D4). Verify the host tests `a_lower_cap_takes_no_policy` and `a_lagging_promotion_without_memory_changes_nothing`, the in-kernel tests of the walks, and the counts of `cargo xtask bench --icount-only`
