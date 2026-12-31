# Isolation

## ADDED Requirements

### Requirement: What copies share of a template's volumes stays
What copies share of the volumes that were a template's alone SHALL stay, once
the template ended, until none of them shares it, for every template whose
files do. A volume on disk SHALL be detached with the last cell that has a
view of it.

#### Scenario: A volume of a template that ended
- **WHEN** a published template with a volume of its own ends, and one of its two copies writes over the volume's blocks, or ends, or does nothing, before the other writes over them
- **THEN** the other copies the blocks for itself in each case, counts the same, and all memory is back when it ends

#### Scenario: A volume on disk of a template that ended
- **WHEN** a published template that reads a volume on disk ends before its two copies, which changed nothing, and these end or lose their view of it
- **THEN** the volume is attached until the last of them did, and detached then
