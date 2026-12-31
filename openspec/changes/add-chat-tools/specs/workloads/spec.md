# workloads

## ADDED Requirements

### Requirement: Static chat agent without tools
Started without tools, the static chat agent SHALL send requests with no
`tools` and a system prompt that says it has none. A tool the model calls
all the same SHALL be answered with an error.

#### Scenario: A model that calls a tool it was not told of
- **WHEN** the model answers an agent without tools with a tool call
- **THEN** nothing runs, the model reads that no such tool exists, and the conversation goes on
