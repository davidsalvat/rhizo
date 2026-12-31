# control-plane

## ADDED Requirements

### Requirement: Tools of a chat
`rhizo chat` and `rhizo web` SHALL take `--tools none`, which starts the
static agent without tools, in a cell that may have no child, with no
module loaded for it. A new chat that names neither tools nor another agent
SHALL be such a chat, and say so, when the kernel holds no Python.
A chat that is ready SHALL say what leaving it with `Ctrl-C` does to its
cell.

#### Scenario: A chat that asks for no tools
- **WHEN** `rhizo chat --tools none` holds a conversation and forks it
- **THEN** both branches go on with it, neither may have a child, and `rhizo module list` is as before

#### Scenario: A kernel without Python
- **WHEN** `rhizo chat --llm URL --model NAME` runs on a kernel built without CPython
- **THEN** it says that the agent has no tools, and the model's answers arrive

#### Scenario: Tools that cannot be
- **WHEN** `--tools` names something unknown, or `none` beside `--agent python`
- **THEN** `rhizo` refuses it with a message
