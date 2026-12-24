## ADDED Requirements

### Requirement: Openings for one cell
The host SHALL be able to mark a rule of a cell's egress policy, for one
address, one TCP port, as opening the deny floor. It SHALL open it for the
cells that hold the mark only, and go with them. No request of a cell and no
`full` policy SHALL set or give a mark.

#### Scenario: Another cell with the same destination
- **WHEN** a cell runs with `--egress model --llm http://192.168.1.5:8080`, and another with egress `full` connects to 192.168.1.5:8080
- **THEN** the first connects, the second gets `EACCES`, and so does a cell started after the first has ended

#### Scenario: A rule without the mark
- **WHEN** a cell's policy allows 192.168.1.5:8080 by a rule the host did not mark
- **THEN** its connection fails with `EACCES`

### Requirement: Who inherits an opening
A fork or a template copy SHALL keep the marks of the policy it copies. A
child's rule SHALL be marked when, and only when, a marked rule of its parent
contains it. A cell moved under another SHALL keep a mark only where both have
it. A mark given to a cell SHALL NOT reach the children it has already.

#### Scenario: A child that uses the model
- **WHEN** an agent with the model's rule marked makes one child with that rule and one with egress `none`, and is forked
- **THEN** the first child and the fork reach the model, and the second child does not

#### Scenario: A mark given late
- **WHEN** the host marks the model's rule of a root whose child has the same rule, then sets the child's policy to that rule again
- **THEN** the child gets `EACCES` for the model until its own policy is set, and reaches it afterwards

#### Scenario: A child with more than the model
- **WHEN** an agent whose policy is a range that holds the model and the model's rule, marked, asks for a child with `full` and for one with that range
- **THEN** the first is refused, as `full` is not within the agent's policy, and the second is made and gets `EACCES` for the model

### Requirement: Openings are not in files
A mark SHALL NOT be written in a snapshot, a bundle or a module, nor taken from
one, whatever its bytes say.

#### Scenario: Loaded elsewhere
- **WHEN** a cell with a marked rule is saved, and loaded with egress for the same destination but no mark
- **THEN** its connection there fails with `EACCES`, until the host gives the mark by name

### Requirement: An opening taken away
When a policy change or a move takes a mark from a cell, the kernel SHALL reset
the cell's connections that only the mark let through.

#### Scenario: Policy changed under a connection
- **WHEN** a cell is connected through a marked rule and the host sets its policy to the same rule without the mark
- **THEN** the connection is reset, and connecting again fails with `EACCES`
