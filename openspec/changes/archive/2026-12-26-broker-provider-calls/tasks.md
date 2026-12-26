# Tasks

- [x] 1.1 A turn is one frame and leaves nothing when it fails (D5, frames
  version 4): in the broker and its engines, and in the kernel, with the
  mark where a turn began, a copy made during the turn and the saved
  record. Verify: `cargo test -p rhizo-accel`; a host test where the fake
  API answers 500 once, the turn is sent again and the provider sees its
  text once; and the in-kernel test of "Saved after a failed turn" on both
  architectures, which fails before the change.
- [x] 1.2 A provider's error fails its request only (D4). Verify: the host
  test of "A provider's error", which fails on main.
- [x] 1.3 No lock and no reader waits for a call; queues and closes (D1,
  D2). Verify: the host test of "A provider that takes its time", which
  fails on main; "Closed while its provider thinks"; "Too much waiting"; a
  call that panics fails its turn only; "Ten forks on a hosted model"
  still records one cache write; `accel.token_rtt_us` before and after.
- [x] 1.4 Calls in flight bounded and served by domain, with 120 s for a
  whole call (D3). Verify: the host test of "One domain asks for too
  much", and a provider that sends a byte at a time is cut off (the test
  sets a short limit); places go to the domains in turn, `llama`'s too;
  and a kernel that never reads holds up no other one's replies.
- [x] 1.5 The kernel puts a lost session's context back before the next
  turn (D5). Verify: the in-kernel tests on both architectures of "A lost
  device's context", for a broken connection and for a broker that lost the
  session, and of the other scenarios of "A lost context", which fail
  without the change; a session whose token ids are no longer kept answers
  `EIO`.
- [x] 1.6 Replies in another order. Verify: in-kernel tests on both
  architectures where the broker answers two sessions the other way round,
  and where a session closes with its request in flight and the broker is
  owed nothing after.
- [x] 1.7 No turn asks for more than an answer carries (D6). Verify: the
  in-kernel test of "More than an answer carries" and the host test of
  "One domain asks for more than a frame carries", which fail without the
  change.
- [x] 1.8 The transcripts of hosted sessions are bounded: `accel.mem` counts
  them, a byte for a byte, with `EDQUOT` past it, and all of them together
  and each domain's have bounds of their own, with `EIO` past them (D7).
  Verify: host tests that reach each bound, through turns and through
  forks, where the session refused goes on as it was and another domain's
  is answered; the help of `--accel-mem` says what it counts.
