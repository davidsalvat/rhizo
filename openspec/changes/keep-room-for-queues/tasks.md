# Tasks

- [x] 1.1 What limits count for queues stays set aside, in one word with the rest. Verify on the host: a property test of queues, pages, limits, children and ends, with refusals, where a cell without a limit takes all it may; and four CPUs that change both counts, and end cells of each other, while a fifth looks.
- [x] 1.2 Pipes, loopback streams and datagrams grow with an allocation that may fail, after asking or holding. Verify on the host: refused at each step of a write, the reader gets every byte once; a datagram is refused whole.
- [x] 1.3 The kernel sets aside, holds and refuses. Verify in the kernel, on one CPU and on four: queues of each kind fill after another cell took the rest, with a limit and without; what the kernel keeps and what is promised to a third cell stay; a new cell runs; all of it comes back. Fails before.
- [x] 1.4 Input waits for memory. Verify in the kernel: a message for a cell without memory for it, and for a copy that shares the pipe with its source, arrives whole once there is.
- [x] 1.5 Queues nobody counts ask, and places made ahead count. Verify on the host: datagrams of many sizes never hold more than a queue's bound, places included. In the kernel: a cell with a limit fills and closes connections nobody accepts, and another then takes all of its own; and so when the host resets connections it filled. All fail before.
- [x] 1.6 Counts on both architectures. Verify: `cell.loopback_rtt_insns`, `cell.pipe_rtt_insns`, `cell.tcp_resume_insns` and `cell.switch_insns` within 0.5 % of main.
  Missed and accepted with #845 (x86_64, AArch64): loopback +1.6 and +1.15 %,
  pipe +0.7 and +0.9 %, TCP resume +0.53 and +0.38 %, switch level.
