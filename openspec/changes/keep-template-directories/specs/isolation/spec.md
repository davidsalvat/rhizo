# Isolation

## ADDED Requirements

### Requirement: A template's directories stay as its files do
What copies share of the directories of a template that ended SHALL stay until
its last copy ends, for every template whose files do.

A copy that joins another domain SHALL go on sharing them, and SHALL count no
more for them until it changes them.

#### Scenario: Directories of a template that ended
- **WHEN** a published template with a directory of many names ends, one of its two copies ends, and the other makes a file there
- **THEN** the directory is copied, the other names are all there, and all memory is back when that copy ends

#### Scenario: A copy that changed one file is kept
- **WHEN** a copy of a template with many directories wrote over one file, or made one, and is kept at its parent's end
- **THEN** it counts what it did before, and reads every file of the template also once that has ended
