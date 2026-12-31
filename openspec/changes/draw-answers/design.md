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

- `type`: `bar`, `line`, `point` or `heat`, whose series are the rows of a map,
  darker the more there is. A series of bars may be a line over them
  (`"type": "line"`), and `stack` puts bars or areas on each other as parts of a
  whole, whose sum the page says. `x`: names, or numbers for `line` and
  `point`. `unit` is optional.
- Lines of different sizes: `right` gives a series an axis at the right, with
  its own `unit`, and `index` begins each at 100. The first form of this design
  had one axis and never two, as two can suggest what is not so. The owner asked
  for the second one, the page had none, and the model said that it was there. So
  the reader has the three ways a press away, whatever the model wrote. Where the
  largest series is 20 times the smallest or more, one of them would be
  flat: such lines have two axes from the start, and the legend says which is at the right.
  If one axis has its 0 so has the other, or a line seems to grow more than it does.
- `color` is one of seven names. Red is only for who asks for it, as it is near orange.
- Years and dates are as far apart as they are, not at equal steps.
- Bounds: 6 series, 31 rows of a map, or 3 of points, as any two of those can come together and
  no more colours can be told apart by everybody; 200 values each, 16 KiB. Bars
  start at 0. `null` is a missing value. Another that is no finite number, lists of different lengths, or an unknown type make it no chart:
  its JSON is folded (3.16). A key the page does not know is ignored.
- Colours by the order of the series, from a palette checked for colour
  blindness in both themes; a legend with two or more; the value on hover, touch
  and keyboard; bars lie down when their names have no room below them; a button that shows the same as a table. The table is what a
  screen reader gets.
- Fewer than four values are shown as that table at once: they are read sooner.
- What helps only at times is the model's to add, and the page's to leave out
  when it is wrong: `axes` names what the title and the unit leave unsaid,
  `look` is the one place that the answer is about, and stands out, and `notes`
  say why a place is as it is, with a point at each.
- A press on a place, or Enter, opens what there is to know of it under the
  chart: its values, where each stands among the others, for a line how much it
  changed, and its note. The page counts these: a model does not write them.
- The text after a chart is not pushed far: up to twelve bars of one series lie
  down, a line of text each with its value at its end and no axis, unless their
  names are of a time, which goes from left to right. What the values are stands
  beside the title, and not again if the title says it. Others are 160 px high.
- What is not the data steps back: about three marks on an axis, none where each
  bar says its value, lines named where they end if there they are apart, or
  else beside the title, and beside the place of `look` the rest in grey.
- One line alone is filled to its axis, bars grow from their 0 once, and of many
  values only the highest or the one of `look` is written.
- The table, and saving the picture (PNG) or the values (CSV), show when one is
  at the chart, and always on a touch screen. Text that a spreadsheet would take
  for a formula is made text.
- While the answer comes, the block shows "Drawing" and the size it will have,
  so that the text below does not jump.

- A chart that a later answer changes keeps what it was: under the newest one
  are its versions, one press each. The page tells it by itself, from the same
  title, or the same places with a series that has the same name or values: a
  small model forgets an identifier. Two charts of one answer are no versions.
  The earlier ones stay where they were said.

## D3. Pictures of the task

Code in a tools' cell can make a picture (a plot of Python's, a PNG). The answer
names it as a Markdown image with a path of the task's files. The page asks the
server for that file, as the panel of files does, and shows it if its first
bytes are of a PNG, JPEG, GIF or WebP: 4 MiB, 4,096 pixels a side, 8 an answer.
The server gives it with its own type and `nosniff`. An SVG is shown as code: it
can hold script and addresses. An address on the network is never fetched and
shows as a link: a picture's address can carry what the model read to somebody
else.

What a snippet writes is in the tools' cell: that one is asked first, then the
agent's.

The page asks for the bytes with its token, as for all else, and shows them from
its own memory: `img-src blob:` is the one line that the policy gets, and with it
no picture can be asked for by its address, not even of this server.

A picture says its path, and offers to save it, only when one is at it, so an
answer does not say where it was saved unless a file was asked for. What are
figures is a chart (D2), whose values can be read, and no picture.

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
A chain, one box after another and nothing else, is in one row if it has room,
and else in longer lines with shorter arrows, so the text under it stays near.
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
not within them has its JSON folded. `time` takes dates (`2026-12-31`, with a time or
not) or plain numbers, all of one kind. On a phone each lies down in one column.
How things connect is a diagram's (D4).

## D6. When a model draws

A drawing must save the reader time. So the instructions say, in this order:

1. Most answers need no drawing.
2. Decide what has to become clear, and then the form for that: before and
   after, or a table by version, for what is new; a list for loose features; a chart for
   figures only; a figure or a diagram for the rest. The first instructions asked for a drawing
   in each slide, and the owner's model gave everything as boxes one after another,
   with the same list below.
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

## D8. Icons before names

A picture before a name says what a thing is before it is read. A model writes the
name of one, `icon:database Orders`, or as Mermaid's users do, `fa:fa-database`;
one that is not known is left out and the name stays. 42 icons are of Lucide (ISC)
and 16 logos of Simple Icons (CC0-1.0, the marks are their owners'). `bun
dev/icons.ts` takes them from the two packages, of 67 MB, into a file of 38 KB that
is in the repository: nothing is fetched by a page or a build. They take the colour
of the words beside them, one more colour would lead the eye away.

A brand's name, written as its owner does, brings its logo by itself if it is the
only one in the name, so a model spends nothing on it. `React`, `Go` and `Rust` are
also words, so they do not.

## D9. Drawings that move

What changes in time is seen better if it changes in time, and nothing else is. Two
things move:

- **A diagram's way:** a point goes along its arrows in the order one follows them,
  those that leave a node at once. All of the drawing is there meanwhile.
- **`play`, a figure:** 2 to 24 moments, each with a text, up to 6 rows of up to 12
  things, and what to look at. The page moves each thing from where it was to
  where it is.

A model writes moments, never code nor times: some lines of data are far fewer
tokens than an animation, and a small model gets them right more often.

How it moves is taken from those who have done it, not from taste:

| Rule | From |
|---|---|
| The drawing follows from the time alone, so it can stop, go back, be tested at any moment, and be made a film later | Remotion, HyperFrames |
| One thing at a time, about a second, slow at both ends; what crosses does not hide the other | [Heer and Robertson, 2007](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/InfoVis2007-DynaVis.pdf) |
| In parts, with a pause after each and the reader in command | [Bétrancourt, 2005](https://tecfa.unige.ch/perso/mireille/papers/Betrancourt05.pdf) |
| A line stays half a second and 0.3 s a word | HyperFrames' notes on movement |
| Nothing bounces, nothing moves as an ornament | all of them |

It plays once by itself when it is first seen whole, and then by its buttons: back,
play or pause, on. Who asked their system for less motion gets the steps without the
way between, and nothing starts by itself.

**Libraries.** Remotion may not be used by a company of more than three without paying
([its licence](https://github.com/remotion-dev/remotion/blob/main/LICENSE.md)), so
Rhizo, under MIT, cannot hold it. Motion Canvas and Revideo (MIT) and HyperFrames
(Apache-2.0) make films from code: the model would write that code, and the page
would have to run it, which its rules forbid (D1). What the page needs of them is a
clock and a line between two points, and it is 200 lines of ours.

## D10. Where each part lives

1. **In the page:** the drawing, the icons and the movement.
2. **In the instructions of an agent on the page:** the forms and when to use each,
   few enough to go with every conversation.
3. **In skills** (`add-cell-creator`, D6): long guides, read only when needed.
4. **A film as a file (MP4, GIF):** an optional skill with a cell of its own, for who
   wants it, with HyperFrames first to be tried: it asks for Node, a browser and
   FFmpeg, too much for all. Not begun; it gets a design of its own.

There are no plugins: a skill has instructions, tools and the permissions it asks for,
which is what a plugin would be.

## D11. An answer in slides, and words tied to the drawing

Some explanations are several drawings with something to say about each. They become
short slides in the answer: a drawing, and its text under it.

**What others do.** ChatGPT writes an interface out of small components and shows it
while it is written ([how](https://openai.com/index/how-we-built-intelligent-ui/));
Claude draws in HTML, and a press on a part asks about it
([help](https://support.claude.com/en/articles/13979539-custom-visuals-in-chat-and-cowork)).
Both run what a model wrote, which this page never does (D1). Among the formats
that only describe, one short line for each thing cost under half the tokens of JSON
([a test](https://medium.com/@shivanathd/a-field-guide-to-generative-ui-a2ui-json-render-openui-1d087911236d)).

**What helps a reader.** Slides and one long page are understood alike in
[five studies](https://quidproquo.cc/posts/design/2026-12-10-infographic-scroll-click-static-en);
what made slides worse was not being able to look back at any time. Many never press a
button, so nothing that matters may wait behind one. So the outcome comes before the
slides, any slide is one press away, and the reader can have all of them in a row.

**What a model writes** is an answer as any other, with one line before each slide:

    [slide] The message comes in
    ```mermaid
    …
    ```
    The **Agent** reads it and decides.

There is no block within a block and no JSON to close. Shown where slides are not known,
as in a terminal, it is the same answer in order. 2 to 8 slides, a name of 60 letters,
one drawing or none in each; more, or only one, is an answer with headings.

**What the reader has:**

- The names of the slides in a row, the one they are at marked, each a press away;
  buttons for the one before and the next, and the arrows of the keyboard. No slide
  passes by itself.
- Three ways to read it: *Slides*, *All* (one under another) and *Text*. What they
  choose is kept for the next answers, in that browser. Until they choose, slides, and
  all in a row for whoever reads in detail once the page has levels.
- While it is written the first slide shows as soon as it has its drawing, the names of
  the others come to the row, and the reader is not moved. The height does not shrink.

**Words tied to the drawing.** A name of the drawing (a box, a series, an item, a thing
that moves) that is also in the text is tied to it, in slides and in any answer: the
pointer or the keyboard on one makes the other stand out and the rest step back. On a
phone, a touch. The page finds the names by itself, as whole words of three letters or
more, once in each stretch of text between two marks, so a model spends nothing on it. Nothing is said
only there: it shows where, not what.

**A press on a part** puts a question about it in the box, for the reader to send or
change. Nothing is sent by itself. Once an explanation can be had in a copy
(`fit-answers-to-the-reader`, D8) it goes there, beside the thread.

## D12. Libraries of charts, and what has three dimensions

The owner asked whether a library would draw better. Measured with Bun 1.5.0,
the parts for bars, lines, pie and points, made small, beside the page of now
(672 KB, 215 KB compressed, all in it):

| | Licence | KB | compressed | Draws in |
|---|---|---|---|---|
| Chart.js 4.6.4 | MIT | 225 | 76 | a canvas |
| uPlot 1.6.32 | MIT | 53 | 23 | a canvas |
| Observable Plot 0.6.19 | ISC | 391 | 131 | SVG |
| ECharts 6.1.0 | Apache-2.0 | 596 | 202 | SVG or a canvas |
| Vega-Lite 6.6.0 | BSD-3-Clause | 862 | 294 | either |
| three.js 0.188.0, a small scene | MIT | 551 | 136 | WebGL |

- **Bars, lines, points and parts stay as they are.** A model writes the same few
  lines of data whoever draws, so a library saves no tokens. On a canvas the
  marks are no elements: words cannot be tied to them (D11), a keyboard cannot
  go through them, and a screen reader finds nothing, unless all that is written
  again beside it. Vega-Lite also makes code from text, which the policy of the
  page refuses unless its slower interpreter is used.
- **A kind of chart that is asked for and not here** (Sankey, map of
  parts within parts) is where ECharts would come in, with its SVG and as a file
  that is only fetched when an answer needs it. Not before one is missed.
  Tried under the page's policy: its SVG draws, and its own box of values does
  not, as it is written as HTML. So lines over bars, stacked areas and maps of
  heat, which the owner asked for on 31 December 2026, are the page's own too.
- **What has three dimensions** is drawn with three.js, also fetched only then: a
  surface, simple solids and their places, points and what joins them. A model
  writes a closed list of shapes with their names, never code. It turns with a
  finger, the pointer or the arrows, does not turn by itself, and has its parts
  in words below. Without WebGL the words are what shows.

## Risks

- **A chart that lies**: bars that do not start at 0, two axes. The page does
  not have them. The numbers are the model's, and the table shows them.
- **Weight**: `page.js` had 571 KB. Charts, figures and diagrams add 41 KB, the icons
  and what moves 48.
- **Hostile data**: the page's tests with a hostile cell get each block.

## Order

Charts, then figures, then diagrams, then words tied to them, then slides, then pictures, each of use alone. Charts are a file of
their own with one line in `formatted.tsx`, so they do not wait for the changes
of the page under way.
