# Draw answers

## Why

Some answers are seen sooner than read: a comparison, a trend, how parts
connect. The page of `rhizo web` draws text, code, tables and formulas. A chart
that a model makes today comes as a drawing of characters, or as code for a
library that the page does not have. The owner asks for visual resources in the
answers, soon, and with a condition: a drawing is there because it is understood
sooner than the words, never for its own sake, and its form follows what is to be
explained, so not everything is a chart.

## What Changes

- Charts from a small block of data in the answer: bars, lines, points.
- Figures for what is not a number: steps, options, before and after, a time line,
  the parts of a thing.
- Diagrams of boxes and arrows, from the part of Mermaid's language that models
  write most.
- Pictures that a task's own tools made, shown in the answer.
- An icon before a name where it helps to know what the thing is.
- Drawings that move where what they explain does: the way through a diagram, and
  how things go from place to place.
- Whatever is not understood is shown as the code it is.

Not here: maps, 3D, video files, and pages that a model writes and the browser
runs.

## Impact

- `cli/page`: one file for each kind. `cells/chat`: a few words of the
  instructions. `cli/src/web/files.rs`: a picture of a task's files.
- No new right for a cell, and nothing is fetched from outside.
