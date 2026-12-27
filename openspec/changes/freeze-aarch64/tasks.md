# Tasks

- [x] 1.1 `cargo xtask` defaults to x86_64 and `check` lints its kernel alone.
  Verify: `cargo xtask check` passes and names no AArch64 step.
- [ ] 1.2 CI runs no AArch64 job, and `ci-ok` waits for none. Verify: actionlint
  passes, and the run of this change ends in `ci-ok` without them.
- [x] 1.3 `AGENTS.md`, the README and the documents say AArch64 is frozen.
  Verify: `python3 .github/scripts/check-links.py` passes.
