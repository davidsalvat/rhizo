# Tasks: built-modules-answer

- [x] 1.1 Refuse a child that could not run (D2). Verify: `module_refusals` and `children_from_inside`, which fail without the check.
- [x] 1.2 `rhizo module build` writes least limits, and `cpu` may be `unlimited` (D1). Verify: `cargo test -p rhizo-cli built_manifests_record_the_build`.
- [x] 1.3 The Python client names what is missing and can ask for CPU time. Verify: `cargo xtask test --only control` with `RHIZO_CPYTHON_SRC`: an agent that asks for no limits gets an answer from a module made by `rhizo module build`, and one that asks too little gets the reason. (CI run 51515405535 of #640)
