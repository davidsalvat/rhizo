# Tasks

- [x] 1.1 A domain's distance from each CPU's clock, with a property test of
  CPUs side by side (`domains_share_side_by_side`: fails before, and without
  each part of the rule) and one of a clock that goes round
- [x] 1.2 In-kernel test on several CPUs: `a_sleeper_wakes_as_soon_by_weight`
  (fails before)
- [x] 1.3 The gated instruction counts of a switch stay within their gate on
  both architectures
  Accepted with #866: `cell.switch_domains_insns` on AArch64 went from 1,065
  to 1,094 and its baseline with it; x86_64 is within its gate.
