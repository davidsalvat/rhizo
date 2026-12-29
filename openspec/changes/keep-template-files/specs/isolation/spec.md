# Isolation

## ADDED Requirements

### Requirement: A template's files stay as its pages do
What copies share of the files of a template that ended SHALL stay until its
last copy ends, if the template was published, withdrawn since or not, or a
copy of it went to another domain. What is set aside for its copies SHALL be
what it is for any other template.

#### Scenario: Copies of a template that ended
- **WHEN** a published template with a file ends, one of its two copies ends, and the other writes over its memory and the file
- **THEN** every write copies, and all memory is back when that copy ends

#### Scenario: Promoted copies
- **WHEN** two copies are promoted at their parent's end, at once or in parts, or by the host before, their template ends with that parent or later, and then one of the copies ends
- **THEN** every write of the other to the file copies

#### Scenario: A template with a limit ends
- **WHEN** a template with a memory limit and a file ends while copies live, some of which wrote half of the file
- **THEN** what is set aside and what is free are right at once, and all of it is back when the last copy ends
