# control-plane delta

## ADDED Requirements

### Requirement: Host checked at start
`rhizo up` SHALL check the host before it starts the VM: vulnerabilities
the host's kernel reports as open, hyperthreads shared by vCPUs, merging of
equal pages, swap, and ECC memory. It SHALL record each finding, with what
to do about it, in the audit log, name them all in one line, and start the VM.

#### Scenario: Open vulnerability
- **WHEN** the host reports one as `Vulnerable` and `rhizo up` runs
- **THEN** one line names the vulnerability and every other finding in a few words each and says where the full text is, the VM starts, and the audit log holds the findings in full

#### Scenario: Clean host
- **WHEN** nothing is found
- **THEN** `rhizo up` prints no warning

### Requirement: Production hosts
With `--production`, `rhizo up` SHALL refuse to start the VM when a check
finds a host unfit or cannot tell, except for ECC memory, which SHALL stay
a warning.

#### Scenario: Refused
- **WHEN** the host merges equal pages and `rhizo up --production` runs
- **THEN** it prints every finding in full, fails naming the setting, and no VM was started

#### Scenario: Unknown
- **WHEN** a file the checks need cannot be read and `rhizo up --production` runs
- **THEN** it fails naming the file

### Requirement: Guest memory never offered for merging
The VM's memory SHALL NOT be offered to the host for merging with equal
pages, on any VMM.

#### Scenario: QEMU
- **WHEN** a VM starts under QEMU
- **THEN** its options turn memory merging off

### Requirement: CPU sets on whole cores
When a client gives a root an exclusive CPU set on a VM whose vCPUs are not
each on a host core of its own, `rhizo` SHALL warn that the hardware may
still be shared, and SHALL refuse it on a VM started with `--production`.
`--pin` SHALL work on every VMM.

#### Scenario: Not pinned
- **WHEN** `rhizo run --cpus 2` runs on a VM started without `--pin`
- **THEN** the cell starts and the warning names `--pin`

#### Scenario: Not pinned, in production
- **WHEN** the same runs on a VM started with `--production`
- **THEN** it fails and no cell starts
