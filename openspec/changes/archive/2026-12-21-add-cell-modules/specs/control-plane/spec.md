# Spec Delta

## ADDED Requirements

### Requirement: Module commands
`rhizo` SHALL offer `module load` (verify and load a signed module),
`module list`, `module build [--twice]` (start a builder for a lockfile),
`module review`, `module approve` (sign with the operator's key and add it
to the catalogue), `module request` (show lockfiles agents asked for) and
`run --modules FILE` (a cell's module policy).

#### Scenario: Build to catalogue
- **WHEN** the operator builds a module from a lockfile, reviews it and approves it
- **THEN** a signed file appears in the catalogue, `module load` accepts it, and the builder's domain is gone

### Requirement: Approvals from the host
The kernel SHALL send the host an event for each module request whose
approver is the host (an `approval-asked` audit record, protocol 5), and
`rhizo approvals`, `rhizo approve ID` and `rhizo deny ID` SHALL list and
answer them. Every answer, and every waiting request refused at its
deadline or cancelled, SHALL be an audit record saying who answered.

#### Scenario: Operator approves
- **WHEN** an agent asks for an `ask` module and the operator runs `rhizo approve` on its request
- **THEN** the agent receives the module's channel

#### Scenario: Nothing waiting
- **WHEN** the operator runs `rhizo approve 7` or `rhizo deny 7` and no request waits as number 7
- **THEN** it is refused, saying so, and `rhizo approvals` lists nothing

### Requirement: Key and proxy commands
`rhizo` SHALL offer `keys generate --purpose modules|revocation`, `keys
rotate`, `keys revoke`, `module resign`, `module check` (loaded or
catalogue modules that are revoked or about to expire), `module unload
[--kill]` and `proxy` (the package proxy, also started by `module build`).

#### Scenario: Revoking a loaded module
- **WHEN** the operator revokes the digest of a module loaded in a running VM and runs `rhizo module check`, then `rhizo module unload --kill`
- **THEN** the check names the module, no new add of it succeeds, and its running copies end

## MODIFIED Requirements

### Requirement: Tree operations from the host
The host SHALL be able to re-parent a cell or make it a root, a root with
an exclusive CPU set (`--cpus`, protocol 5), narrow or set its egress and
limits, kill, suspend or resume a whole subtree, and grant, list and
revoke handles (`rhizo reparent`, `policy`, `grant`, `grants`, `revoke`,
and `--tree` on `kill`, `suspend` and `resume`).

#### Scenario: Grant and revoke from the host
- **WHEN** the host grants a channel between two cells, they exchange a message, and the host revokes it
- **THEN** the message arrives, and after the revocation both ends read end of file

#### Scenario: A child made a root with CPUs of its own
- **WHEN** `rhizo reparent N --to root --cpus 2-3` makes a cell with a child of its own a root on a VM with 4 CPUs
- **THEN** both run only on CPUs 2 and 3 from then on, and a set for a move under a cell, or one holding CPU 0, is refused with the cell left where it was
