# Tasks

- [x] 1. What copies share of a template's files stays until its last copy ends (D1 to D3). Verify: the host test `held_files_stay_while_shared`; the in-kernel `template_dropped_under_two_domains`, `a_template_a_cell_copied_ends` and `a_template_whose_copies_were_promoted_ends`, which fail before, and `a_template_with_a_limit_ends_with_its_files_held`, on 1 and on 4 CPUs (done on x86_64; AArch64 is frozen, #867).
