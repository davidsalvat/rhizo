# Tasks

Needs `keep-room-for-queues` and the fix of issue #741. Each test is first run
without the change and fails for the reason the proposal gives.

- [x] 1.1 `rhizo-cap`: channels pass to another cell or close to new messages (D2, D5). Verify `cargo test -p rhizo-cap` with a property test against a model of who counts each channel, over cells that make channels, end, are suspended and resumed: each live channel counts for one cell that has not ended or takes no message, and its room is given back once
- [x] 1.2 `rhizo-net`: senders that wait wake, and what `poll` says (D2). Verify `cargo test -p rhizo-net`
- [x] 1.3 `rhizo-cell`: the meter counts room and limit in one change (D5). Verify `cargo test -p rhizo-cell`
- [x] 1.4 Kernel: `settle` hands them on, also past a parent that ended and to a suspended one (D1, D4). Verify the in-kernel `channels_count_for_the_parent_of_their_maker`, with children that end one after another until the parent is refused, and `channels_of_a_root_that_ended_take_no_more` with `cargo xtask test --only ktest` on both architectures
- [x] 1.5 Modules: the node keeps the room of its ended modules' channels, the meter splits the budget (D1). Verify `cargo test -p rhizo-cap -p rhizo-cell`, with a property test that budget left, living modules and that room add up to the budget, and the in-kernel `channels_of_ended_modules_count_in_the_budget` with `cargo xtask test --only ktest` on both architectures
- [x] 1.6 On 4 CPUs, a cell without a limit takes all the memory it can while children with full channels end: the parent still gets all of its limit but the channels' room, and no more is set aside than is free. Verify with `cargo xtask test --only ktest-smp` on both architectures
- [x] 1.7 `loopback_rtt`, `channel_rtt` and the end of a cell in the pull request, before and after, on both architectures. No baseline is raised
  Accepted with #845, which raised six baselines, each with its reason.
