# Tasks

- [x] 1.1 A write moves whole blocks. Verify: the host test
  `another_cell_sees_blocks_whole` fails before (the file ends 344 bytes into
  a block) and passes after; `a_block_with_a_page_missing_is_written_up_to_it`
  passes before and after; no gated instruction count is worse.
- [x] 1.2 The reader of `volume_grows_under_its_cells` says the block and the
  count it got when a file does not end where a block does. Verify: the
  in-kernel test passes, its check as strict as before.
