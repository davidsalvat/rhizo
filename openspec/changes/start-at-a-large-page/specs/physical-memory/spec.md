# physical-memory Delta

## ADDED Requirements

### Requirement: Frames start at a large page
A kernel that has just started SHALL hand out the free frames from the first
2 MiB block after its image on before the free frames between its image and
that block. Those SHALL count as free memory and SHALL be handed out once no
others are free.

#### Scenario: The frames next to the image come last
- **WHEN** the kernel's image ends inside a 2 MiB block and every free frame is taken, one at a time
- **THEN** the first is the first frame of the next block, and those before that block come after all others

#### Scenario: Memory ends before the next block
- **WHEN** no free frame lies at or after the first 2 MiB block that follows the image
- **THEN** the free frames before it are handed out
