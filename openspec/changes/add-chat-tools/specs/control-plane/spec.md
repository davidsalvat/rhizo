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

### Requirement: Tools in a cell from an image
`rhizo chat` and `rhizo web` SHALL take `--tools bun` and `--tools python`,
which give the agent a tools' cell: a child of the agent's cell, started from an image named by a
digest that `rhizo` holds, with no network and no descendants.
`rhizo` SHALL fetch nothing without the person's yes, and SHALL say before
it fetches when the VM has too little memory, with the command that starts
one large enough. It SHALL publish no image that a user names.

#### Scenario: Files and code in one place
- **WHEN** the model writes a file with one tool and a snippet reads it, in this message or a later one
- **THEN** the snippet finds what was written

#### Scenario: No way out
- **WHEN** a snippet connects to the model's server, or to any other address
- **THEN** the connection is refused

#### Scenario: Python with nothing compiled
- **WHEN** `rhizo chat --tools python` runs on a kernel built without CPython
- **THEN** a Python snippet answers

#### Scenario: Both languages in one VM
- **WHEN** a chat with Bun's tools and one with Python's run in one VM, and each loses its tools' cell
- **THEN** each gets a new one of its own language

#### Scenario: Too little memory
- **WHEN** either runs in a VM too small for it
- **THEN** nothing is fetched, and the message holds the whole `rhizo up` line to use

### Requirement: Forking and suspending a chat with tools
A fork SHALL give each new branch its own copy of the tools' cell, with its
variables and files, between turns only. A fork that fails SHALL leave the
first conversation, its limits and its tools as they were, and no cell of
its own. Suspending and resuming a branch SHALL act on both cells.

#### Scenario: Two branches
- **WHEN** a chat with a variable and a file is forked and both branches change them
- **THEN** each branch reads its own

#### Scenario: A step refused
- **WHEN** the kernel refuses any request of a fork
- **THEN** the cells and limits are those from before it, and the first conversation answers

#### Scenario: `rhizo` killed in a fork
- **WHEN** `rhizo` is killed between two requests of a fork and `rhizo chat --cell` joins either agent
- **THEN** that agent has one tools' cell and a new chat's limits, and answers a snippet

#### Scenario: After a resume
- **WHEN** a branch is suspended and resumed
- **THEN** a snippet reads the variables and files from before
