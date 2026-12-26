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

### Requirement: What the kernel misses reaches the host
When the kernel reports at start that a speculation protection is not
visible to it, `rhizo up` SHALL print the report as a warning, with what
one cell could read and what to do about it, and SHALL record it in the
audit log. It SHALL NOT refuse to start for it, with `--production` or
without. Only what the kernel printed before it answered the host, when no
cell exists, SHALL count as its report.

#### Scenario: Predictions not kept apart
- **WHEN** a VM starts whose CPU shows the kernel no separate predictions
- **THEN** `rhizo up` warns that no such protection is visible to the kernel, names another VMM or CPU model and a VM per tenant as the ways out, and the audit log holds it

#### Scenario: Clearing hidden
- **WHEN** a VM starts on a CPU that leaks its buffers and does not show that it can clear them
- **THEN** `rhizo up` names the problem, says that the hypervisor does not show the clearing and what a cell could read, and names `--clear-buffers` and what it costs

#### Scenario: A cell prints the report
- **WHEN** a cell prints exactly the line the kernel's report has
- **THEN** `rhizo up`'s state and the audit log's reports stay as they were

#### Scenario: Nothing missing
- **WHEN** the kernel reports nothing
- **THEN** `rhizo up` prints nothing about it

### Requirement: Buffer clearing forced by the host
`rhizo up --clear-buffers` SHALL make the kernel clear the CPU's buffers on
every return to a cell, for the whole VM, even where the CPU does not show
that it can. No cell SHALL be told of it or able to change it. Its help SHALL
say that the effect cannot be confirmed there.

#### Scenario: Forced
- **WHEN** a VM starts with `--clear-buffers` on a CPU that hides the clearing
- **THEN** the kernel clears on every return to a cell and `rhizo up` no longer names the option as missing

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
