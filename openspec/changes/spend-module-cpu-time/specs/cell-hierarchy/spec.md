## ADDED Requirements

### Requirement: CPU time is paid where it is used
When a cell is moved to another parent or made a root on request, the CPU
time that it and its descendants used so far SHALL leave their limits and
those of the cells that were above them, and their use SHALL count from
zero in the new place. What each cell may still use SHALL not change, with
one exception: time a cell used past its limit SHALL come out of what its
parent may use itself, as at a cell's end, and no further than that. A move
that is refused SHALL change no limit and no count.

#### Scenario: Moved and ended
- **WHEN** the host moves a cell that used CPU time, with a child that did too, from one parent to another, where both use more and end
- **THEN** the first parent's limit lost what they used under it, the second's what they used after the move, and all the rest of the reservations came back

#### Scenario: Loaded as a root, then moved
- **WHEN** a file whose cell had used most of its limit is loaded as a root and then moved under a parent
- **THEN** the parent reserves only what was left, the cell can use no more than that, and the parent pays only for what it used there

#### Scenario: Nothing left
- **WHEN** a cell whose CPU time limit was lowered to no more than what it had used is moved before its next slice ends
- **THEN** its limit is zero, not unlimited, and it ends after its next slice

#### Scenario: Past the limit
- **WHEN** a cell that used 10 ms more than its limit is moved away from a parent that may still use 50 ms itself, and another from a parent that may still use 4 ms
- **THEN** the first parent may use 40 ms and the second nothing, and no other cell may use less

#### Scenario: Moved while suspended
- **WHEN** a suspended cell is moved and then resumed
- **THEN** it can use what it had left when it was suspended, no more and no less

#### Scenario: Refused move
- **WHEN** a move is refused because the new parent has no room, the cell's handles forbid it or memory is short
- **THEN** the limits and counts of every cell are as before

#### Scenario: The limit after a move
- **WHEN** the operator runs `rhizo ps --tree` after moving a cell that used CPU time
- **THEN** the cell's CPU time limit shows that much less
