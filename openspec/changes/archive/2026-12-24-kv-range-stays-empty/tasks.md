# Tasks

- [x] 1.1 Loaded from bytes, a snapshot loses its pages in the KV range,
  uncounted; verify in-kernel, on both architectures:
  `a_file_puts_no_page_in_the_kv_range` (fails before the change)
- [x] 1.2 A resume costs nothing more: the instruction counts of `resume`,
  `resume_touch` and `resume_eager` on both architectures, in the pull request
