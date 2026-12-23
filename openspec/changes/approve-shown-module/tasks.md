# Tasks

- [ ] 1.1 A waiting add keeps the digest of the module shown, and is refused with `ESTALE` if it would get another (D1); verify the in-kernel `approvals_are_of_the_module_shown` with `cargo xtask test --only ktest`, which fails without the change
