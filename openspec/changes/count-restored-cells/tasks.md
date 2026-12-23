# Tasks

- [x] 1.1 The meter counts pages to restore ahead; verify the host test `pages_to_restore_count_before_they_are_back`
- [x] 1.2 A resume in place takes over the count, one from bytes counts all it brings; verify the in-kernel `files_count_after_a_resume` on both architectures, which fails without it
- [x] 1.3 Private copies count beside files; verify the in-kernel `files_count_after_a_promotion` on both architectures, which fails without it
- [x] 1.4 `rhizo load --memory` says when the cell is past its limit; verify the host test `a_load_past_its_limit_is_told`
- [ ] 1.5 `cargo xtask test` on both architectures, and `cargo xtask bench --icount-only`: `resume`, `resume_eager`, `resume_touch` and `crowded_resume` within their thresholds
