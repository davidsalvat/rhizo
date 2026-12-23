# Tasks

- [ ] 1.1 A turn is one frame and leaves nothing when it fails, in the
  broker and its engines (D5, frames version 4). Verify: `cargo test -p
  rhizo-accel`, and a host test where the fake API answers 500 once, the
  turn is sent again and the provider sees its text once.
- [ ] 1.2 A provider's error fails its request only (D4). Verify: the host
  test of "A provider's error", which fails on main.
- [ ] 1.3 No lock and no reader waits for a call; queues and closes (D1,
  D2). Verify: the host test of "A provider that takes its time", which
  fails on main; "Closed while its provider thinks"; the queue's bound; a
  call that panics fails its turn only; "Ten forks on a hosted model"
  still records one cache write; `accel.token_rtt_us` before and after.
- [ ] 1.4 Calls in flight bounded and served by domain, with 120 s for a
  whole call (D3). Verify: the host test of "One domain asks for too
  much", and a provider that sends a byte at a time is cut off (the test
  sets a short limit).
- [ ] 1.5 The kernel's and the snapshot's side of D5. Verify: in-kernel
  tests on both architectures of "Saved after a failed turn" and "A lost
  device's context", each failing before the change.
- [ ] 1.6 Replies in another order. Verify: in-kernel tests on both
  architectures where the broker answers two sessions the other way round,
  and where a session closes with its request in flight and the broker is
  owed nothing after.
