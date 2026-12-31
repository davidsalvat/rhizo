# drawn-answers

## ADDED Requirements

### Requirement: Charts
The page SHALL draw a `chart` block of an answer as bars, lines or points with
elements of its own, SHALL offer the same values as a table, and SHALL show a
block that is no chart within its bounds as code.

#### Scenario: Two series
- **WHEN** an answer has a chart block with two series
- **THEN** the page draws it with a legend, and its values can be read with the keyboard

#### Scenario: Not a chart
- **WHEN** the block has an unknown type, too many values or no JSON
- **THEN** it is shown as code

### Requirement: Pictures of the task
The page SHALL show a picture that an answer names if it is a PNG, JPEG, GIF or
WebP among the files of that task. It SHALL NOT fetch a picture from any other
address.

#### Scenario: An address outside
- **WHEN** an answer has an image with an `https` address
- **THEN** the page shows a link and asks for nothing

### Requirement: Diagrams
The page SHALL draw flowcharts and sequences written in the part of Mermaid's
language that the design lists, and SHALL show anything else as code.

#### Scenario: Boxes and arrows
- **WHEN** an answer has a `mermaid` block with a flowchart of six nodes
- **THEN** the page draws its nodes and arrows with their texts, and no two nodes overlap
