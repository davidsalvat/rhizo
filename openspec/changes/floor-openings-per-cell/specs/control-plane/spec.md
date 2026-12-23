## ADDED Requirements

### Requirement: A model endpoint is opened for its cell
`rhizo` SHALL open the endpoint of `--egress model --llm` for the cell it is
given to, not for the VM. With a kernel of the previous protocol version, which
cannot, it SHALL say that every cell whose policy allows the endpoint reaches it.

#### Scenario: The floor is unchanged
- **WHEN** `rhizo run --egress model --llm URL` starts a cell
- **THEN** no `floor` audit record is written, and the cell's `policy` in `rhizo ps --tree` shows the opening
