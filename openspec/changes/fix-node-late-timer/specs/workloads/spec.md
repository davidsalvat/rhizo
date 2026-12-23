## ADDED Requirements

### Requirement: Timer pauses a late host still finds
A program frozen at a pause that is a timer counted from its own clock
(Node.js's `wait`) SHALL keep pausing until it is a copy, so that a host
late by the whole timer still finds it paused after its line.

#### Scenario: A timer already due when the program waits
- **WHEN** Node.js, run with `wait`, loses its CPU for 60 ms between arming its 50 ms timer after `warm` and the call that waits for it
- **THEN** it waits on its next timer, the host freezes it there, and every copy (resumed, forked, from the template) prints the whole answer
