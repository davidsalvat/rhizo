# Tasks

- [x] 1. What copies share of a template's directories and tables stays until its last copy ends (D1). Verify: the host test `held_directories_stay_while_shared` and the in-kernel `a_template_with_many_names_ends`, which fail before; the areas `sharing` and `walks` on 1 and on 4 CPUs; `cell.fork_insns` and `cell.fork_with_files_insns` level (x86_64; AArch64 is frozen, #867).
- [x] 2. Copies that join another domain share them on, and count no more for them (D3). Verify the in-kernel tests `kept_copies_count_only_what_they_changed` and `promoted_cells_at_their_limit_are_kept`, and `what_copies_share_of_a_template_stays_the_hosts` as it is; the areas `sharing`, `walks`, `hierarchy`, `fork` and `quotas` on 1 and on 4 CPUs (x86_64; AArch64 is frozen, #867).
