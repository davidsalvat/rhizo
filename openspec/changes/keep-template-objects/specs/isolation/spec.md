# Isolation

## ADDED Requirements

### Requirement: What a template had open stays as its files do
What copies share of the pipes, event counters and `epoll` instances of a
template that ended SHALL stay until its last copy ends, for every template
whose files do. A copy that joins another domain SHALL go on sharing them.

#### Scenario: A pipe of a template that ended
- **WHEN** a published template with unread input ends, and its last copy is written more input
- **THEN** the pipe is copied for it, as for any other copy, and all memory is back when the copy ends
