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
- **THEN** it is not drawn, and its JSON is folded

### Requirement: Lines of different sizes
The page SHALL let the reader see the lines of a chart on one scale, on two, or
each from 100, whatever the answer asked for. It SHALL begin with two where some
would be flat beside the others, and SHALL say which series is at the right.

#### Scenario: A country beside the world
- **WHEN** an answer has a chart with two lines, one 100 times the other
- **THEN** the smaller has an axis at the right, and the legend says so

### Requirement: Versions of a chart
The page SHALL offer, under a chart that changes one of an earlier answer, what
it was before. The agent SHALL be told to change its drawing when the user
speaks of it, and to say what the page cannot do.

#### Scenario: A line is added
- **WHEN** a user asks to add a series to a chart, and the next answer has both
- **THEN** the newer chart says that it is version 2 of 2, and the first is a press away

### Requirement: Figures
The page SHALL draw a `figure` block as steps that were done, a guide for the user to
follow, options, a change, a time line or parts, as its type says, and SHALL NOT draw a block that is none of them within the
bounds.

#### Scenario: Which to choose
- **WHEN** an answer has a figure of three options with one marked best
- **THEN** the page shows the three side by side with that one marked

#### Scenario: What the user is to do
- **WHEN** an answer has a guide of three steps and the user presses the number of the first
- **THEN** the second stands out, and what it says to type can be copied as it is shown

### Requirement: A drawing that is not as it should be
The page SHALL draw a block that has the form of a chart or a figure whatever it says
that it is, and read one whose brackets are not all closed at its end if no value may be
missing. The JSON of one that it cannot draw SHALL be folded under a line that says so. A
figure that says only what the words of the answer say SHALL be left out, with the heading
over it, and one of a single thing without more than a text SHALL be shown as words.

#### Scenario: A greeting that is drawn
- **WHEN** an answer greets the user, and then has a figure of one step with the same greeting, marked as `json`
- **THEN** the page shows the greeting once, without the figure, its heading or its JSON

#### Scenario: Cut within a number
- **WHEN** a chart ends in the middle of its values
- **THEN** it is not drawn

### Requirement: Charts however they are written
The page SHALL draw a chart whose series have points of their own, or whose `x` and `y`
name its axes. It SHALL show a table of ten rows or more of figures over time as a line
chart, whose table is a press away, once if the answer draws the same values too. A table
whose numbers can be read in two ways SHALL stay a table.

#### Scenario: Population over a century
- **WHEN** an answer has a table of 22 years with a figure each, and then a chart of the same as pairs of year and figure
- **THEN** the page shows one chart, with the title of the second

#### Scenario: Two and a half, or two thousand five hundred
- **WHEN** all the figures of such a table are as `2.500`
- **THEN** the table is shown as it was written

### Requirement: Drawings that earn their place
The agent SHALL be told to draw only what is understood sooner seen than read, to
choose the form after what it explains, and not to repeat a drawing in words.

#### Scenario: A sentence is enough
- **WHEN** a question is answered by one sentence
- **THEN** the instructions ask for no drawing

#### Scenario: A greeting, and a text that was asked for
- **WHEN** the user only greets, or asks for a quotation or a letter
- **THEN** the instructions ask for one short sentence, or for the text alone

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

### Requirement: Icons
The page SHALL draw the icon that is written before a name of a figure or a diagram if
it has it, and SHALL draw the logo of a brand that is named alone in one. It SHALL
leave out an icon that it does not have, and SHALL fetch none.

#### Scenario: An icon that is not there
- **WHEN** a node is written `icon:unicorn Horn`
- **THEN** the page shows a node with the name `Horn`

### Requirement: Drawings that move
The page SHALL move a `play` figure from moment to moment, and SHALL show the way
through a diagram along its arrows, but of a chain whose arrows say nothing. It SHALL let the reader pause, go back and go on
a step at a time, and SHALL start nothing by itself for who asked their system for less
motion.

#### Scenario: A step back
- **WHEN** a figure of two moments has played and the reader steps back
- **THEN** each thing is where the first moment says

#### Scenario: Less motion
- **WHEN** the reader's system asks for less motion and a diagram comes
- **THEN** nothing moves, and a step on shows the next arrow at once

#### Scenario: A chain without words
- **WHEN** a diagram is `A --> B --> C` and no arrow says anything
- **THEN** it stands still, with nothing to press

### Requirement: Words tied to a drawing
The page SHALL make the part of a drawing stand out while the reader points at its name
in the text beside it, and the name while they point at the part, by pointer, keyboard or
touch. It SHALL hide nothing that is said only there.

#### Scenario: A name in the text
- **WHEN** a diagram has a box `Agent`, the text says "Agent", and the pointer is on that word
- **THEN** that box stands out from the others

### Requirement: An answer in slides
The page SHALL show an answer of two to eight `[slide]` lines as slides, each a drawing with
its text under it, SHALL let the reader go to any of them at once, and SHALL let them have all in a
row or the text alone instead. It SHALL pass no slide by itself, and SHALL show anything
outside those bounds as an answer with headings.

#### Scenario: All in a row
- **WHEN** the reader chooses to have all in a row and another answer in slides comes
- **THEN** that answer is shown in a row too

#### Scenario: Names that hardly fit
- **WHEN** the names of the slides are a little wider than the answer
- **THEN** the names of those not shown are cut short, whole on hover, and no bar to scroll is there

#### Scenario: While it is written
- **WHEN** the reader is at the first slide and the third is being written
- **THEN** the page stays at the first, and shows the names of the others
