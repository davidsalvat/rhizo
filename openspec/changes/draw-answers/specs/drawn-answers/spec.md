# drawn-answers

## ADDED Requirements

### Requirement: Charts
The page SHALL draw a `chart` block of an answer as bars, lines or points with
elements of its own, SHALL offer the same values as a table, and SHALL show a
block that is no chart within its bounds as code. A chart of fewer than four
values SHALL be shown as that table.

#### Scenario: Two series
- **WHEN** an answer has a chart block with two series
- **THEN** the page draws it with a legend, and its values can be read with the keyboard

#### Scenario: Not a chart
- **WHEN** the block has an unknown type, too many values or no JSON
- **THEN** it is shown as code

### Requirement: Figures
The page SHALL draw a `figure` block as steps that were done, a guide for the user to
follow, options, a change, a time line or parts, as its type says, and SHALL show a block that is none of them within the
bounds as code.

#### Scenario: Which to choose
- **WHEN** an answer has a figure of three options with one marked best
- **THEN** the page shows the three side by side with that one marked

#### Scenario: What the user is to do
- **WHEN** an answer has a guide of three steps and the user presses the number of the first
- **THEN** the second stands out, and what it says to type can be copied as it is shown

### Requirement: Drawings that earn their place
The agent SHALL be told to draw only what is understood sooner seen than read, to
choose the form after what it explains, and not to repeat a drawing in words.

#### Scenario: A sentence is enough
- **WHEN** a question is answered by one sentence
- **THEN** the instructions ask for no drawing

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
