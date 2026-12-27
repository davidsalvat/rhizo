# Tasks: requests-leave-the-cpu

## 1. Kernel

- [ ] 1.1 The rule and its place in the loop of `control.rs` (design D2, D3).
      Verify: a host property test of the rule, over any lengths of requests
      and slices; an in-kernel test on both architectures, with 1 and 4 CPUs,
      where a request is always waiting and more cells compute than there are
      CPUs: a slice ran after each 2 ms of requests. It fails without the
      rule on any machine, as no slice runs at all. Also: requests with
      pauses, a cell that a request woke, and the only cell, whose sleep
      ends while requests are answered. After #774, whose file it
      touches.
      In main (#814, in #852) with its tests. Left: the test with a cell that a
      request woke.
- [x] 1.2 The two metrics (design D6). Verify: seen on KVM, on Firecracker
      and Cloud Hypervisor, to show the fault on main and not after 1.1, on
      at least five machines, one of the class of D4 if one is drawn;
      `control.roundtrip_us` and `control.fork_us` do not move.

## 2. Server

- [x] 2.1 Places and turns (design D5). Verify: host tests against a kernel
      that answers when told: never more than 16 scoped requests sent and not
      answered, nor 8 of one scope, a `list` that passes a scope whose
      requests are answered late, turns between scopes, order within one,
      the operator's sent at once, and a lost connection that leaves nobody
      waiting.
- [x] 2.2 Connections of `rhizo scope`. Verify: a host test of the spec's
      scenario.
- [ ] 2.3 The table of D5 measured again with 1.1 and 2.1, and the number
      kept or changed with it; a `fork` of 1,024 copies too, and the
      operator's `kill` behind 16 of them.
