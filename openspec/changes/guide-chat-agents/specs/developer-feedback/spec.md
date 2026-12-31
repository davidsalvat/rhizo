# developer-feedback

## ADDED Requirements

### Requirement: Instructions taken from another project
The repository SHALL name the commit from which it took OpenCode's
instructions, and a command SHALL bring the newest and show what changed. A
weekly job SHALL say when there is something new. What agents are given SHALL
change only with a change of this repository.

#### Scenario: OpenCode changes a file we use
- **WHEN** the weekly job finds that it differs from the commit we name
- **THEN** an issue is opened with the difference, and agents go on with what they had
