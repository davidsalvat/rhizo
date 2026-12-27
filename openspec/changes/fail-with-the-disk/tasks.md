# Tasks: fail-with-the-disk

- [x] 1. The driver hands over a flush that succeeded after those in flight
      with it (D2). Verify `cargo test -p rhizo-virtio blk`:
      `blk_a_flush_ends_after_those_beside_it`.
- [x] 2. Volumes and the table's write fail with any flush (D1). Verify
      `cargo test -p rhizo-fs store`:
      `a_flush_that_fails_for_another_loses_nothing_acknowledged`,
      `a_table_is_not_durable_after_a_flush_that_failed_for_a_volume` and
      `a_volume_that_sent_nothing_goes_on_after_a_failed_flush`.
- [x] 3. The kernel tells them. Verify `cargo xtask --arch x86_64 test --only
      ktest`: `volume_fails_with_a_flush_of_others`. AArch64 is frozen
      (`freeze-aarch64`): not run there.
