## MODIFIED Requirements

### Requirement: Fast check command
`cargo xtask check` SHALL run formatting, lints for every crate (the
kernel and the cells for x86_64), host tests and
the crate dependency rules without booting a virtual machine, and SHALL print
how long it took.

#### Scenario: Quick verification
- **WHEN** a developer runs `cargo xtask check` on a built workspace
- **THEN** it reports success or the first failure without starting any VMM, and prints its duration

### Requirement: Split in-kernel tests
`RHIZO_SHARDS=N` SHALL split the in-kernel tests of `ktest` and `ktest-smp`
over `N` VMs that together run each test exactly once. A failing VM's
reproduce command SHALL carry `RHIZO_SHARDS=N`.

#### Scenario: Two shares
- **WHEN** `RHIZO_SHARDS=2 cargo xtask test --only ktest` runs
- **THEN** two VMs run, each prints the tests it ran, and every test runs in one of them

#### Scenario: A share fails
- **WHEN** a test fails in one VM of `RHIZO_SHARDS=2 cargo xtask test --only ktest`
- **THEN** the reproduce command printed starts with `RHIZO_SHARDS=2`

### Requirement: Quick checks first
CI SHALL run formatting, lints for every crate, host tests and the crate dependency rules (`cargo xtask check`) in one job that
starts together with the jobs that build kernels or boot VMs. When it
fails, it SHALL cancel the run, so those jobs stop, and the run SHALL
fail.

#### Scenario: Lint warning
- **WHEN** a pull request introduces a lint warning
- **THEN** the quick job fails, the jobs that build kernels or boot VMs are cancelled, and `ci-ok` fails

### Requirement: Test steps split over machines
`cargo xtask test --part K/N` and `cargo xtask ci --part K/N` SHALL run
the `K`-th of `N` shares of the test steps, dealt by each step's estimated
cost and independently of any other option, so that for every `N` the `N`
parts together run every step exactly once, including steps added later.
`ci` SHALL run its lints and its x86_64-only steps in part 1 only. CI
SHALL split the tests over two runners this way.

#### Scenario: Two runners
- **WHEN** `cargo xtask ci --part 1/2` and `--part 2/2` run on two machines
- **THEN** each test step of `cargo xtask ci` runs on exactly one of them, and only the first runs the lints

#### Scenario: A new step
- **WHEN** a step is added to `test` without a cost estimate
- **THEN** it runs in exactly one part
