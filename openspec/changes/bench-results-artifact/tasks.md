# Tasks

## 1. Workflow

- [x] 1.1 `bench.yml` uploads `bench-results.json` as the artifact `bench-results` (also on failure) in place of the `bench-results-N` annotations, keeping `bench-medians` and `bench-runner`; verify `cargo xtask check` (actionlint in CI) and a `bench` run whose artifact holds every metric of its `bench-medians` annotation and the `runner` object
- [ ] 1.2 AGENTS.md, `bench/README.md` and `docs/img/gen.py` take the artifact; verify `openspec validate bench-results-artifact --strict` and the `docs` job's link check
