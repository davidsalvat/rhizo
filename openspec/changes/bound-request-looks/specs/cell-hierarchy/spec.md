# Spec delta: cell-hierarchy (bound-request-looks)

## ADDED Requirements

### Requirement: Requests hold the host for a bounded time
The host SHALL take the requests of cells for at most 5 ms before it goes on
with its own work, and SHALL answer at least one each time. It SHALL go on
with the next cell that asked, so that no cell's requests keep another's
waiting for more than one request of each.

#### Scenario: Requests without end
- **WHEN** cells on every other CPU send requests without end, the host runs cells until a given time, and a cell of another domain asks once
- **THEN** the run ends at that time, but for the request being answered, and the cell that asked once gets its answer
