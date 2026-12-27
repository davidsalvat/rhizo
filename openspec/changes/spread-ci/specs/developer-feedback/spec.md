## MODIFIED Requirements

### Requirement: Test steps split over machines
`cargo xtask test --part K/N` and `cargo xtask ci --part K/N` SHALL run
the `K`-th of `N` shares of the test steps, dealt by each step's estimated
cost and independently of any other option but `--no-host`, so that for every
`N` the `N` parts together run every step exactly once, including steps added
later. `ci` SHALL run its lints in part 1 only, and its x86_64-only steps in
the last part only, beside the others.

#### Scenario: Two runners
- **WHEN** `cargo xtask ci --part 1/2` and `--part 2/2` run on two machines
- **THEN** each test step of `cargo xtask ci` runs on exactly one of them, and only the first runs the lints

#### Scenario: A new step
- **WHEN** a step is added to `test` without a cost estimate
- **THEN** it runs in exactly one part

## ADDED Requirements

### Requirement: Host tests once in a CI run
`--no-host` SHALL leave out the host tests and nothing else. CI SHALL run them
once, in the quick checks, and SHALL split the tests on QEMU over two runners
with `--no-host`.

#### Scenario: Without the host tests
- **WHEN** both parts run with `--no-host`
- **THEN** each step but the host tests runs on exactly one of them

### Requirement: A machine for each step of a KVM VMM
CI SHALL run `ktest`, `ktest-smp` and `control` on Firecracker, and `ktest-smp`
and `control` on Cloud Hypervisor, each on a runner of its own.

#### Scenario: Firecracker
- **WHEN** CI runs for a code pull request
- **THEN** the three steps run at the same time on three runners, and `ci-ok` needs all three
