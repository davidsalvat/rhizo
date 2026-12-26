# Spec Delta

## MODIFIED Requirements

### Requirement: Hung test runs are terminated
The in-kernel test command SHALL stop a test VM that prints nothing for a
configured time limit, and one that still runs after 20 times that limit in
all (10 minutes by default), whatever it prints. It SHALL report the run as
failed, say which of the two limits ended it, and show the console output. A
VM under a debugger, and one that runs no tests, has no limit in all.

#### Scenario: Kernel hangs during tests
- **WHEN** a test VM produces no output and no exit status for the time limit
- **THEN** the VM is terminated
- **AND** the command reports a timeout and exits with a non-zero status

#### Scenario: Long suite
- **WHEN** a test VM keeps printing test results for longer than the limit on silence, and ends within the limit in all
- **THEN** it is not stopped

#### Scenario: A hang that goes on printing
- **WHEN** a test VM still prints when the limit in all has passed
- **THEN** the VM is terminated
- **AND** the command names that limit, shows the console output and exits with a non-zero status
