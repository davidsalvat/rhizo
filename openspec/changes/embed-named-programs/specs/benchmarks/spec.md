# benchmarks

## ADDED Requirements

### Requirement: Programs in a benchmark kernel
A benchmark kernel SHALL hold the test programs its benchmarks name and no
others. A benchmark that names a program that does not exist SHALL fail the
build.

#### Scenario: A test program is added
- **WHEN** a program that no benchmark names is added to `cells/`
- **THEN** the benchmark kernels hold what they held before

#### Scenario: A name that is wrong
- **WHEN** a benchmark names a program that does not exist
- **THEN** the kernel does not compile
