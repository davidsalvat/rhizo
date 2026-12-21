# Spec Delta

## ADDED Requirements

### Requirement: Shells and tools with processes
Where the cells' architecture is the host's, the distribution's `bash`,
`git`, `python3` with `subprocess` and `gcc` SHALL run as cells allowed
processes, and print what they print on Linux run the same way: a
`bash` script with pipelines, substitutions, background jobs and a
trap; `git` init, add, commit, log and a hook; `subprocess` with pipes
and a timeout; `gcc` compiling and running a program.

#### Scenario: git with a hook
- **WHEN** `git init`, `git add`, `git commit` with a `pre-commit` hook script and `git log --oneline` run in a cell allowed processes
- **THEN** each prints the output recorded from Linux and exits with 0

#### Scenario: subprocess timeout
- **WHEN** CPython runs `subprocess.run(["sleep", "10"], timeout=0.5)`
- **THEN** `TimeoutExpired` is raised after about 0.5 s and the child was ended by `SIGKILL`
