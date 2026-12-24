# Tasks

- [x] 1.1 The proof and its frames (D1), version 5, in `rhizo-accel`.
  Verify: host tests of the proof (each input changes it, the sides'
  differ), of the frames, and of their decoding from hostile bytes.
- [x] 1.2 The broker serves nobody who has not proved itself (D1, D2), and
  a session only its own connection (D3). Verify, each failing without its
  part:
  "A client without the key", "A replayed proof", "Many clients
  that prove nothing", "Another connection's
  session" and "A connection ends".
- [x] 1.3 The kernel's side, the key in `accel` (control protocol 11) and
  `broker.key` (D1, D2). Verify: in-kernel tests on both architectures of
  "A false broker", "A broker of another VM", "A broker that says
  nothing" and of a turn sent before the proof ends; the `control`
  step registers and uses an accelerator, and its key is in no log, no
  command line and no environment; `accel.token_rtt_us` before and after.
- [x] 1.4 Hosted caches by boot and domain (D4). Verify: the host test of
  "The same prompt in two VMs", which fails without
  the boot in the key.
- [x] 2 `llama-server` slots by owner, and a check that the server keeps
  them apart (D4). Verify: host tests of two domains in turns, of a server
  that shares prompts or drafts, and of one that restarts; with
  `RHIZO_LLAMA`, the pinned server computes the whole prompt for the second
  domain, and is refused as it starts by default; the prefill it costs is
  in D4.
