# Tasks

- [x] 1. What a copy of a template copies counts until it ends, and so does what a cell still shares once it joined another domain (D1). Verify: the host test `what_a_template_gave_counts_until_the_end`, also with forks between the changes; the in-kernel `a_copy_counts_what_it_changed_until_it_ends`, which fails before; the areas `sharing`, `walks`, `hierarchy`, `fork` and `quotas` on 1 and on 4 CPUs (done on x86_64; AArch64 is frozen, #867); `cell.fork_insns` and `cell.fork_with_files_insns` level.
