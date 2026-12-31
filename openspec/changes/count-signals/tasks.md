# Tasks: count-signals

- [ ] 1.1 Notices between cells at the cost of their sender (D1). Verify:
  in-kernel test `a_signal_is_paid_by_its_sender` on 1 and 4 CPUs, which fails
  without the charge, for a signal that is handled, one that ends its target and
  one of the host's; host test of coalesced notices; `signal.rtt_insns` against
  main (D2).
