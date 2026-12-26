# Tasks: skip-idle-save

- [x] 1.1 One save for a build that imports nothing (D1). Verify: the control step refuses a package whose import changes its files, built with `--import`, and builds it without; the time of numpy's build before and after, in the pull request. (CI run 51520820894 of #645)
- [x] 1.2 `--deadline` for `module review --files`. Verify: host tests of the arguments, and the control step with a deadline of 1 ms. (CI run 51520820894 of #645)
