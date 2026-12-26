## ADDED Requirements

### Requirement: Forks keep the deadlines of waits on descriptors
A copy of a live cell SHALL keep the deadline of each call that waits on
descriptors with a timeout: made again in the copy, the call SHALL time out
when the source's does.

#### Scenario: Forked half way
- **WHEN** a cell is forked 1.5 s into a wait of 2 s in `epoll_pwait`
- **THEN** the copy's call times out 2 s after the wait began, as the source's does
