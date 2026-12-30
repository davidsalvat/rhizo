# Tasks

- [x] 1. What copies share of a template's pipes, event counters and `epoll` instances stays until its last copy ends (D1). Verify: the host test `held_objects_stay_while_shared` and the in-kernel `a_template_with_unread_input_ends`, which fail before, and `kept_copies_count_only_what_they_changed`, whose template has unread input; the areas `sharing`, `walks`, `hierarchy`, `fork` and `quotas` on 1 and on 4 CPUs; `cell.fork_insns` and `cell.fork_with_files_insns` level (x86_64; AArch64 is frozen, #867).
