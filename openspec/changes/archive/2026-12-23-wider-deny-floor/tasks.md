# Tasks

- [x] 1.1 The private ranges, the card's network and what opens them in
  `Net::floored`. Verify with host tests: the first and last address of each
  range and those beside them, by TCP and UDP; an exact endpoint; a range that
  opens neither the gateway nor what is denied by name; a lease that moves and
  widens the card's network, and the connection it resets.
- [x] 1.2 `rhizo up --allow` and the addresses of the host's interfaces. Verify
  with host tests of the floor the options give, and that the address a packet
  leaves from is among those found.
- [x] 1.3 The floor's audit in as many records as its rules take. Verify with a
  host test of the pieces, and the `control` step in CI.
- [x] 1.4 `net.egress_check_insns` within its gate on both architectures, any rise
  over main explained in the pull request. Verify with the instruction counts
  of CI.
