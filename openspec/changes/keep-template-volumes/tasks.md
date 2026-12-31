# Tasks

- [ ] 1. What copies share of a template's volumes stays until none of them does (D1, D2). Verify: the host test `held_volumes_stay_while_shared` and the in-kernel `what_copies_share_of_a_templates_volume_stays`, which fail before, and `volume_goes_with_the_last_copy_of_a_template`; the areas `views`, `volumes`, `sharing`, `hierarchy`, `fork` and `quotas` on 1 and on 4 CPUs; `cell.view_end_insns` and `cell.fork_insns` within their gates (x86_64; AArch64 is frozen, #867).
