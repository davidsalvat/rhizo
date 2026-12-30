# Tasks

- [x] 1. What copies share of a template's directories and tables stays until its last copy ends (D1). Verify: the host test `held_directories_stay_while_shared` and the in-kernel `a_template_with_many_names_ends`, which fail before; the areas `sharing` and `walks` on 1 and on 4 CPUs; `cell.fork_insns` and `cell.fork_with_files_insns` level (x86_64; AArch64 is frozen, #867).
