## ADDED Requirements

### Requirement: Reviewed pull requests tested joined
A draft code pull request SHALL run only the docs, quick and dependency
policy jobs, and SHALL have no `ci-ok` result. A pull request from a branch
`train-*`, which joins reviewed ones on main, SHALL run every job even as a
draft.

#### Scenario: Draft
- **WHEN** a draft code pull request is pushed to
- **THEN** CI runs the quick checks, boots no VM, and gives no `ci-ok` result

#### Scenario: Several joined
- **WHEN** a draft pull request from `train-a` joins three reviewed ones on main
- **THEN** CI runs every job once for the three

## MODIFIED Requirements

### Requirement: CI runs by change class
A docs pull request SHALL run only the validation of the specs and of the
changes it touches, the check of relative Markdown links, and the image
checks when an image or its generator changed. A host-tools pull request
SHALL also run the quick checks and the control-plane step. A code pull
request that is not a draft SHALL run every job. Main SHALL run every job
once a day and on request.

#### Scenario: Design-only pull request
- **WHEN** a pull request changes only files under `openspec/changes/`
- **THEN** CI validates the specs and that change, checks the Markdown links, and builds no kernel

#### Scenario: Code pull request
- **WHEN** a pull request that is not a draft is classified *code*
- **THEN** CI runs every job

### Requirement: Test steps split over machines
`cargo xtask test --part K/N` and `cargo xtask ci --part K/N` SHALL run
the `K`-th of `N` shares of the test steps, dealt by each step's estimated
cost and independently of any other option, so that for every `N` the `N`
parts together run every step exactly once, including steps added later.
`ci` SHALL run its lints and its x86_64-only steps in part 1 only. CI
SHALL split the tests of each architecture over two runners this way.

#### Scenario: Two runners
- **WHEN** `cargo xtask --arch aarch64 ci --part 1/2` and `--part 2/2` run on two machines
- **THEN** each test step of `cargo xtask --arch aarch64 ci` runs on exactly one of them, and only the first runs the lints

#### Scenario: A new step
- **WHEN** a step is added to `test` without a cost estimate
- **THEN** it runs in exactly one part
