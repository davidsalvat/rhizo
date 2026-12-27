# Proposal

## Why

Every kernel change is written, tested and measured twice. AArch64 is emulated
on GitHub's runners, so its tests are the slowest jobs, and nobody runs Rhizo
on it today. The project owner decided on 27 December 2026 to stop: the code
stays, but it is neither tested nor programmed for.

## What changes

- x86_64 is the only architecture developed, tested and measured, and the
  default of `cargo xtask`.
- The AArch64 code is frozen: not deleted, not maintained. A change to shared
  code may leave its kernel broken.
- CI loses the AArch64 jobs; `cargo xtask check` no longer lints that kernel.
- Host tests of AArch64 formats run with the others while they pass.
- `AGENTS.md` says how changes are joined and what collides, with the figures
  in `docs/working-method.md`.

## Impact

- Specs `architectures`, `developer-feedback`, `benchmarks`. Other specs that
  name AArch64 or both architectures are read by the new requirement "AArch64
  is frozen", not rewritten one by one.
- Open changes: their tasks and verifications on AArch64 are dropped.
- Security: nothing said of AArch64 is guaranteed any more
  (`docs/security.md`).
- Risk: thawing it later means catching up with every change since. The last
  tree tested on it is that of commit 2b4a431.
