# Design

## D1. The page draws, the model says what

The model gives data and the page makes the drawing, from a closed list of
forms. No SVG, HTML or script of a cell reaches the page as such: the page builds
its own elements, as it does with formulas. So the page's policy
(`default-src 'none'`) stays, and a drawing follows the page's colours, light and
dark, and its text sizes.

A library was weighed. Mermaid and the chart libraries write styles into the
elements, which the policy refuses, and weigh from hundreds of KiB to more than the whole
page. What is needed first is a few forms, each small.

## D2. Charts

A fenced block `chart` with JSON:

```json
{"type": "bar", "title": "Time to fork, ms", "x": ["16 MiB", "128 MiB"],
 "series": [{"name": "Rhizo", "y": [147, 728]}, {"name": "Other", "y": [7254, 38669]}]}
```

- `type`: `bar`, `line` or `point`. `x`: names, or numbers for `line` and
  `point`. `unit` is optional. One vertical axis, never two.
- Bounds: 6 series, or 3 of points, as any two of those can come together and
  no more colours can be told apart by everybody; 200 values each, 16 KiB. Bars
  start at 0. `null` is a missing value. Another that is no finite number, lists of different lengths, or an unknown type make it no chart:
  it is shown as code. A key the page does not know is ignored.
- Colours by the order of the series, from a palette checked for colour
  blindness in both themes; a legend with two or more; the value on hover, touch
  and keyboard; bars lie down when their names have no room below them; a button that shows the same as a table. The table is what a
  screen reader gets.
- Fewer than four values are shown as that table at once: they are read sooner.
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

A group is laid out by itself and then takes its place as one box, so nothing
of another is within it. An arrow that leaves a group has a way of its own out of
it: drawn behind a box it would seem to come from there. Arrows go along or across and turn
in corners. Those that leave one side of a node have one line as far as they can,
and so those that come to one; two others are kept apart (in 4 of 1,200 drawings at random, all with many arrows, two touch for 8 pixels). An arrow to its own node
is a line of that node's text. From left to right is turned from the top down
where it would be too wide; `RL` and `BT` are drawn as `LR` and `TB`, with the
arrows as they are.
Of what Mermaid's own code does nothing is copied.

## D5. Figures

Most of what is explained is no number. A fenced block `figure` with JSON has a
`type`, a `title` and `items`, each with a `name` and a `text`, so that one shape is
learned and not five. What each type adds:

| `type` | It explains | Besides | Drawn as |
|---|---|---|---|
| `steps` | what was done, or how one gets there | `result` of a step | a closed path with what each step gave at its side; the last stands out |
| `guide` | what the user is to do by hand | `run` (to type), `check` (how to know that it went well) | the step they are at stands out; what to type has a button that copies it; a press on a number says it is done |
| `options` | which to choose | `good`, `bad` (lists), `best` | cards side by side, the chosen one marked |
| `change` | what is different | `before`, `after` | two columns with an arrow, what changed marked |
| `time` | when, and how long | `from`, `to` | a line with its spans to scale |
| `parts` | what a thing is made of | `items` within an item | boxes within boxes, two levels |

What was done and what is to be done are two things, and no reader should have to
find out which one they see. What is copied from a guide is what it shows, to the
letter, and the page runs nothing. Which steps are done is known to the open page
only.

The eye goes where there is contrast, so there is little of it: one colour, for
what decides or what comes out (the last result, the step one is at, the best
option, the choices and the end of a flow). The rest is grey or plain. Lines are
straight, with corners.

Bounds: 12 items (6 options, 24 parts in all), names of 60 letters, texts of 200,
1,000 for `run`,
16 KiB. A text may have code, bold and formulas, as a line of an answer may; the one
backslash that models write in a formula is taken as it is meant. What is
not within them is shown as code. `time` takes dates (`2026-12-31`, with a time or
not) or plain numbers, all of one kind. On a phone each lies down in one column.
How things connect is a diagram's (D4).

## D6. When a model draws

A drawing must save the reader time. So the instructions say, in this order:

1. If a sentence or a short table says it, do not draw.
2. Decide what has to become clear, and then the form for that. Charts are for
   figures only.
3. The outcome is said in words. What the drawing shows is not said again: it
   stands in place of that text, not beside it.
4. One drawing an answer, unless the user asks for more.


The agent is told only when `rhizo web` starts it (its option `--page`): in a
terminal a chart is its data. At the quick level a drawing after the first paragraph
folds with the rest, and the fold says "with a chart".

## D7. How it is known to be good

With `measure-chat-answers`, 20 runs of each of three questions on the owner's
model for each form: how many blocks draw, how many come as code, and how many have
the form that was meant. Under 15 of 20 that draw, the form is too hard and changes.
The same with three questions that a sentence answers: more than 1 of 20 with a
drawing, and the instructions change. The owner then looks at one answer of each
form beside the same in words, and says which was understood sooner: a form that
loses is taken out.

## Risks

- **A chart that lies**: bars that do not start at 0, two axes. The page does
  not have them. The numbers are the model's, and the table shows them.
- **Weight**: `page.js` has 571 KB. The charts and the diagrams together get
  40 KB, counted in the PR.
- **Hostile data**: the page's tests with a hostile cell get each block.

## Order

Charts, then figures, then diagrams, then pictures, each of use alone. Charts are a file of
their own with one line in `formatted.tsx`, so they do not wait for the changes
of the page under way.
