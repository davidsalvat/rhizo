## ADDED Requirements

### Requirement: Budgets on the limits request
The `limits` request of control protocol version 6 SHALL carry an
optional trailing record that sets or removes a cell's own network
budget and its deadline, absent when it changes nothing, so a `limits`
request without one has the bytes it has today. Encoding it for
protocol version 5 SHALL fail with a version error.

#### Scenario: Older protocol
- **WHEN** a `limits` request with a deadline is encoded for protocol version 5
- **THEN** encoding fails with a version error

### Requirement: The limits record is checked
Decoding the record SHALL refuse unknown bits, non-zero padding, an
unknown action and a time without an action. A client scoped to a
subtree SHALL be refused a higher rate, more connections, a later
deadline or a removed one.

#### Scenario: Scoped widening
- **WHEN** a client scoped to a subtree asks for a later deadline for a cell in it
- **THEN** the request is refused and audited as a scope denial

### Requirement: Budget flags
`rhizo run`, `rhizo load` and `rhizo policy` SHALL take `--net-rate`,
`--net-conns`, `--deadline` and `--on-deadline` (`suspend` by default).
For `run` and `load` with a network budget, the cell SHALL be made with
egress `none`, given its budget, and only then given the egress asked
for; if either step is refused, `rhizo` SHALL kill the cell it made and
print the refusal. If that cell ended before, there is nothing to hold, and
`rhizo` SHALL show its output and its end as without a budget.

#### Scenario: Run with a budget
- **WHEN** `rhizo run --egress model --net-rate 1M --deadline 10m agent` runs
- **THEN** the agent reaches its model within 1 MiB/s and is suspended after ten minutes of live time

#### Scenario: Over before its budget
- **WHEN** `rhizo run --net-rate 1M hello` runs a program that prints a line and exits at once
- **THEN** `rhizo` shows the line and `exited 0`

### Requirement: Expired deadlines in the control kernel
The control kernel SHALL act on an expired deadline as `suspend --tree`
or `kill --tree` of the cell would, so its table, replies and observers
see an ordinary suspension or kill, and SHALL record an `expired` audit
record naming the cell, the action and the cells it reached.

#### Scenario: Killed at the deadline
- **WHEN** a cell run with `--deadline 1s --on-deadline kill` is still running after one second
- **THEN** `rhizo ps` shows it killed and `rhizo audit tail` shows an `expired` record for it
