# Isolation

## ADDED Requirements

### Requirement: A template's files stay as its pages do
The files of a published template SHALL stay as its pages do after it ended,
also if it was withdrawn before, until its last copy ends.

#### Scenario: Copies of a template that ended
- **WHEN** a published template with a file ends, one of its two copies ends, and the other writes over its memory and the file
- **THEN** every write copies, and all memory is back when that copy ends
