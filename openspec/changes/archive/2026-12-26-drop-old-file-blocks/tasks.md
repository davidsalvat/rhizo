# Tasks

- [x] 1. The page cache holds a page's name, not its block (D1). Verify: the
  host tests `a_page_knows_whether_its_block_is_held_elsewhere`,
  `a_kept_page_holds_no_block_and_never_stale_bytes` (a map after each way a
  file's page changes) and `page_cache_scopes`.
- [x] 2. A kept page takes one frame in the kernel. Verify: the in-kernel test
  `kept_file_pages_count` with 1,024 pages kept, which fails before 1, on both
  architectures.
- [x] 3. Instruction counts are level with main or better. Verify: the
  instruction count jobs of the pull request.
