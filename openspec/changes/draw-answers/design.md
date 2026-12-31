# Design

## D1. The page draws, the model says what

The model gives data and the page makes the drawing, from a closed list of
forms. No SVG, HTML or script of a cell reaches the page as such: the page builds
its own elements, as it does with formulas. So the page's policy
(`default-src 'none'`) stays, and a drawing follows the page's colours, light and
dark, and its text sizes.

A library was weighed. Mermaid and the chart libraries write styles into the
elements, which the policy refuses, and weigh from hundreds of KiB to more than the whole
page. What is needed first is three forms of chart.

## D2. Charts

A fenced block `chart` with JSON:

```json
{"type": "bar", "title": "Time to fork, ms", "x": ["16 MiB", "128 MiB"],
 "series": [{"name": "Rhizo", "y": [147, 728]}, {"name": "Other", "y": [7254, 38669]}]}
```

- `type`: `bar`, `line` or `point`. `x`: names, or numbers for `line` and
  `point`. `unit` is optional. One vertical axis, never two.
- Bounds: 6 series, 200 values each, 16 KiB. Bars start at 0. A value that is no
  finite number, lists of different lengths, or an unknown type make it no chart:
  it is shown as code. A key the page does not know is ignored.
- Colours by the order of the series, from a palette checked for colour
  blindness in both themes; a legend with two or more; the value on hover, touch
  and keyboard; a button that shows the same as a table. The table is what a
  screen reader gets.
- While the answer comes, the block shows "Drawing" and the size it will have,
  so that the text below does not jump.

## D3. Pictures of the task

Code in a tools' cell can make a picture (a plot of Python's, a PNG). The answer
names it as a Markdown image with a path of the task's files. The page asks the
server for that file, as the panel of files does, and shows it if its first
bytes are of a PNG, JPEG, GIF or WebP: 4 MiB, 4,096 pixels a side, 8 an answer.
The server gives it with its own type and `nosniff`. An SVG is shown as code: it
can hold script and addresses. An address on the network is never fetched and
shows as a link: a picture's address can carry what the model read to somebody
else.

`img-src 'self'` is the one line that the policy gets.

## D4. Diagrams

A block `mermaid` with a `flowchart` or `graph` (nodes with text, the usual
shapes, arrows with text, `subgraph`) or a `sequenceDiagram` (participants,
messages, notes). Models know this language by heart, and a form of our own
would be written worse by small ones. The page reads that part, lays it out in
layers and draws it. Bounds: 60 nodes, 120 arrows, 16 KiB. `click`, `style`, `%%{init}`
and links are read past and do nothing. What is outside the part is shown as code.
Of what Mermaid's own code does nothing is copied.

## D5. When a model draws

The instructions get three lines: the form of a chart, that a chart is for four
or more values that are compared or change, and that a drawing never stands in
for the outcome in words. At the quick level a drawing after the first paragraph
folds with the rest, and the fold says "with a chart".

## D6. How it is known to be good

With `measure-chat-answers`, 20 runs of each of three questions on the owner's
model: how many blocks draw, how many come as code, and how many drawings were
asked for by nothing. Under 15 of 20 that draw, the form is too hard and changes.

## Risks

- **A chart that lies**: bars that do not start at 0, two axes. The page does
  not have them. The numbers are the model's, and the table shows them.
- **Weight**: `page.js` has 571 KB. The charts and the diagrams together get
  40 KB, counted in the PR.
- **Hostile data**: the page's tests with a hostile cell get each block.

## Order

Charts, then pictures, then diagrams, each of use alone. Charts are a file of
their own with one line in `formatted.tsx`, so they do not wait for the changes
of the page under way.
