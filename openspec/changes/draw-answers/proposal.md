# Draw answers

## Why

Some answers are seen sooner than read: a comparison, a trend, how parts
connect. The page of `rhizo web` draws text, code, tables and formulas. A chart
that a model makes today comes as a drawing of characters, or as code for a
library that the page does not have. The owner asks for visual resources in the
answers, soon.

## What Changes

- Charts from a small block of data in the answer: bars, lines, points.
- Pictures that a task's own tools made, shown in the answer.
- Diagrams of boxes and arrows, from the part of Mermaid's language that models
  write most.
- Whatever is not understood is shown as the code it is.

Not here: maps, 3D, animation, and pages that a model writes and the browser
runs.

## Impact

- `cli/page`: one file for each kind. `cells/chat`: a few words of the
  instructions. `cli/src/web/files.rs`: a picture of a task's files.
- No new right for a cell, and nothing is fetched from outside.
