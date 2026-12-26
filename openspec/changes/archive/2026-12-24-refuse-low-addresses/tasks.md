# Tasks

## 1. The floor

- [x] 1.1 `USER_START` in `rhizo-cell`; the ELF loader and the write-or-execute ranges hold to it. Verify: `the_lowest_addresses_hold_no_segment` and `wx_ranges_from_outside_are_checked`.
- [x] 1.2 `mmap` refuses it with `EPERM`. Verify: `nothing_maps_the_lowest_addresses`.
- [x] 1.3 Snapshots: pages, ranges, heap and mapping cursor (D3). Verify: `the_last_cursors_a_snapshot_may_have_map_nothing` and the host tests of `rhizo-snapshot`, which fail with each check taken out.

## 2. Close

- [x] 2.1 The in-kernel tests pass on both architectures (real programs still start, and saved cells still load) and `openspec validate refuse-low-addresses --strict`.
