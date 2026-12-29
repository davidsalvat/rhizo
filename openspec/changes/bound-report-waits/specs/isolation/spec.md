## ADDED Requirements

### Requirement: The wait for memory under report is bounded
An allocation or check of room that waits for blocks under a balloon report
SHALL wait one second at most in all, however many rounds of reports end
meanwhile. At the end of that time it SHALL try once more and, refused, SHALL
fail without waiting again.

#### Scenario: Rounds end and give no room
- **WHEN** a round ends at each try of an allocation that no round has room for
- **THEN** it is refused once one second has passed
