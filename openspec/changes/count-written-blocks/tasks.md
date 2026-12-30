# Tasks

- [ ] 1. A block names the account that counts it, and a file system says what its cell counts (D1, D2, D4). Verify: the host tests of `counted_tests.rs`: `a_copy_counts_what_it_writes` (random writes, truncations, removals, renames, copies, suspends and ends against a plain model), `a_shared_directory_counts_what_is_written`, `a_copy_of_a_volume_counts_what_it_writes`, `who_leaves_counts_what_it_copies`; the first fails if a write leaves the account as it was
- [ ] 2. A truncation asks for the block it changes (D1). Verify: the host test `a_truncation_counts_the_block_it_changes`
- [ ] 3. The host keeps what a suspended cell did not count, and copies count as their source or as they write (D2, D5). Verify: the in-kernel tests `a_copy_counts_the_file_data_it_writes` and `a_suspended_copy_counts_its_file_data_once`, on 1 and on 4 CPUs (x86_64; AArch64 is frozen, #867)
- [ ] 4. No instruction count passes its gate; those that moved are in the pull request
