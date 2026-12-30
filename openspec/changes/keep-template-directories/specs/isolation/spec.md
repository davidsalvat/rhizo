# Isolation

## ADDED Requirements

### Requirement: A template's directories stay as its files do
What copies share of the directories of a template that ended SHALL stay until
its last copy ends, for every template whose files do.

#### Scenario: Directories of a template that ended
- **WHEN** a published template with a directory of many names ends, one of its two copies ends, and the other makes a file there
- **THEN** the directory is copied, the other names are all there, and all memory is back when that copy ends
