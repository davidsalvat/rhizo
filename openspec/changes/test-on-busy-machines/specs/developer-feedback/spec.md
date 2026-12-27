## ADDED Requirements

### Requirement: Tests on a busy machine
Every night CI SHALL run the in-kernel tests on 1 CPU and on 4 CPUs beside
more busy programs than the machine has CPUs. A pull request SHALL NOT wait
for them.

#### Scenario: A test that times the host
- **WHEN** a test fails when the host stops its VM for some milliseconds
- **THEN** the night's run on a busy machine can fail by it, and names it

#### Scenario: A pull request
- **WHEN** CI runs for a pull request
- **THEN** the job is skipped, and `ci-ok` does not wait for it
