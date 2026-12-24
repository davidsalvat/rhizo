## ADDED Requirements

### Requirement: A model endpoint is opened for its cell
`rhizo` SHALL open the endpoint of `--egress model --llm` for the cell it is
given to, not for the VM. With a kernel of the previous protocol version, which
cannot, it SHALL say that every cell whose policy allows the endpoint reaches it.

#### Scenario: The floor is unchanged
- **WHEN** `rhizo run --egress model --llm URL` starts a cell
- **THEN** no `floor` audit record is written, and the cell's `policy` in `rhizo ps --tree` shows the opening

#### Scenario: A kernel of the version before
- **WHEN** `rhizo run --egress model --llm URL` starts a cell on a kernel of the previous protocol version
- **THEN** the endpoint is carved out of the VM's floor, a `floor` audit record says it, and `rhizo` warns that every cell whose egress allows it gets there

#### Scenario: A parent without the opening
- **WHEN** `rhizo run --parent N --egress model --llm URL` names a parent whose policy does not open the endpoint
- **THEN** it is refused, and no cell is made

## REMOVED Requirements

### Requirement: Model endpoints named by clients
**Reason**: naming an endpoint for one cell opened it to every cell whose
policy allowed it.
**Migration**: "A model endpoint is opened for its cell".
