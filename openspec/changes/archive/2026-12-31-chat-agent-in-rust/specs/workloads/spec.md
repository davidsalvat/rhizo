# workloads

## MODIFIED Requirements

### Requirement: Static chat agent
A statically linked chat agent (`cells/chat`) SHALL hold the same
conversation as `agent_chat.py` against an OpenAI-compatible model,
running file tools itself and adding the `python` module on its first
snippet, which it sends over the module's `repl:python` channel.
It SHALL be the default of `rhizo chat`; `--agent python` SHALL choose
the CPython agent.

#### Scenario: Recorded chat
- **WHEN** the static chat agent runs the recorded chat against the fake model
- **THEN** its conversation equals the transcript, the `python` module is added at the first snippet only, and `rhizo chat` with no `--agent` starts it

## ADDED Requirements

### Requirement: Hostile answers to the static chat agent
Whatever the model's server sends, the static chat agent SHALL neither end
nor take memory without a bound: an answer it cannot read, or one past its
bounds (headers, body, JSON values, nesting), SHALL fail the turn with a
line that says why, and the next message SHALL be answered.

#### Scenario: An answer that never ends
- **WHEN** the server sends chunks without end
- **THEN** the agent stops reading at its bound, says that the model failed and why, and answers the next message on a new connection

#### Scenario: Damaged JSON
- **WHEN** an answer is cut short, nested too deep, has a bad escape or a wrong length
- **THEN** the turn fails with a line that says so and the agent goes on
