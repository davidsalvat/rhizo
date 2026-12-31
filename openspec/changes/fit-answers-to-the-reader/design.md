# Design

## Context

What others do, read on 31 December 2026:

- **Orca** (MIT, commit 4c73f4d) has no level and no such skill. Its bots get
  instructions: a question is one line under 140 characters, its choices are
  given as choices and its reasons apart; what was started is said in one line;
  a brief has under ten lines and leads with what needs action. Its program then
  looks at each question a bot asks, by fixed rules, and tells the bot what makes
  it hard to read. A user of theirs has asked for one style for all agents.
- **Qwen Code** has output styles as instructions, one of them "Concise"; Claude
  Code has a setting for its style too.
- **Caveman** is a skill that drops articles and filler words. One guide quotes
  a measure by JetBrains: 8.5 % fewer output tokens than Claude Code without it,
  on 82 pairs of tasks. Its own authors measured 3 % over "Answer concisely".

Ideas are taken, no text and no code.

The parts it builds on: `stream-answers` (lines with a mark from the agent, the
page folding thoughts), `add-web-chat` (modes, `say`), `guide-chat-agents` (the
words of the agent).

## D1. Outcome first, and what the page may fold

The instructions ask that an answer begin with a paragraph that gives the
outcome and can be read alone: at most two sentences, no greeting and no
account of what was done. Detail comes after a blank line.

The page does not judge words. **The first paragraph is what comes before the
first blank line**, and the page folds the rest only if all of these hold:

- the level of whoever reads is Quick: two people see one answer each their way;
- the first paragraph is text, of 400 characters at most.

The rest begins folded as it is written, and its line says that it is being
written: nothing that was on the screen is taken away. If the rest ends at under
200 characters it opens by itself, which only adds below.

Otherwise the answer is whole, as today. So a model that ignores the instruction
costs its reader nothing. What is folded says how much it is ("12 lines more", and "with a drawing" if it has one),
is found by the browser's search (in Chromium; others not tried), and is copied with the rest.

## D2. Three levels, in plain words

| Level | What the agent is told with the message | The page |
|---|---|---|
| Quick | Answer in the outcome alone; two sentences if they do. | folds the rest |
| Normal | nothing | whole |
| Detailed | Explain how you got there, what you checked, and other ways. | whole |

- The level goes **with the message**, as one field of three values that `rhizo`
  checks, not in the instructions the talk began with. What the model's server
  has read already stays as it was, and the level can change at every message.
- The sentence is added by the agent and is marked as not from the user. The page
  shows the user's message without it.
- Ideas are messages too, and carry it.
- It is remembered in the browser. A guest of the local network has their own.
- Quick must not make an answer less true. Whole sentences, with their "not" and
  their "unless": a style that drops words saves little and is harder to read for
  who is in a hurry, who is the one it is for.
- Quick shortens the answer, not the work: steps, checks and thinking stay.

## D3. Shorter, and more detail

An answer has two actions. **More detail** unfolds it if it is folded, which
asks nobody. Otherwise both send a message of the page's own ("the same in two
sentences", "the same with its detail") at that level. The first answer stays.
An answer asked for with its detail begins unfolded, for a reader at Quick too.
The two are on the last answer only, as "the same" is what was said last.
No text is made shorter by anything but the model: a cut sentence can say the
opposite.

## D4. A correction cannot be missed

The agent is told: if something in an earlier answer was wrong, begin with one
line `[correction] what was wrong -> what is right`, and never correct in
passing. The agent takes a first line that begins so and prints it as a line of
its own kind, as it prints a review. The page:

- shows it over the answer, with a word and a symbol, not by colour alone:
  "Correction", what was said struck through, what is right after it;
- puts "Something said up to here is corrected below" with a link on the answer
  before it: what was wrong may have been said earlier, and the page cannot know;
- marks the task in the list until somebody has seen it;
- leaves the earlier text as it was. What was said was said.

It is text of a cell: drawn as text, one line, 300 characters at most. It can
mark an answer of its own task and nothing else. A model can fail to say that it
was wrong, and this cannot find that out.

The page's reader who writes "that is wrong" gets the same: the instruction says
to check first, and to say so if the earlier answer was right.

## D5. What no level hides

At every level, outside the fold:

- corrections, and lines of the agent itself (stopped, failed, no room);
- cards that wait for an answer;
- what was rounded, left out, assumed or not run. The instruction for Quick says
  to keep it in the first paragraph. The page cannot check that, so 4.1 counts it.

## D6. Reading after being away

A task that ended while nobody looked shows its first paragraph under its name
in the list, two lines at most and in the comfortable mode only: often that is all there is to read. It is the
same paragraph as in D1 and asks no model.

## D7. How it is known to help

With `measure-chat-answers`, the same tasks at the three levels, 20 runs each:
words read before the outcome, whether the first paragraph has the right result
alone, whether what was assumed is still there, tokens and time. Quick stays only
if it gives as many right answers as Normal. And the owner uses it for some days.

## D8. What to explain, one press away

The owner: an answer at the quick level leaves the reader with two or three
things they may want to know, offered below it, without getting in the way.

- **The model writes them, at the end of the same answer**, as lines
  `[explain] How it got there`: no second request, so they cost what 20 to 40
  tokens cost. The sentence of the quick level asks for them, on the page only (`--page`): two or three, of
  this answer and not general ones, and none if nothing is worth it.
- The agent takes the lines that begin so at the end of an answer, 3 at most and
  60 characters each, and prints each as a line of its own kind. They go out of
  the conversation the model reads: kept there it learns to write them always,
  and their tokens are paid at every turn.
- The page shows them as one quiet row under the answer, once it has ended.
  Those of older answers show only when pointed at or reached with the keyboard.
- **The explanation comes beside the thread, not in it.** Pressing one makes a
  copy of the task's cell, as an idea is made, and asks the copy. Its answer
  comes in a block under the answer it explains, which folds. The copy ends with
  its answer. The task's agent knows nothing of it and can be written to
  meanwhile: what is written while the copy is made, some milliseconds, waits
  for that. The copy can be made only between two answers, and has no Stop:
  removing the explanation ends it, and the option comes back.
- **Pinned**, it counts: the block stays open, is marked as part of the thread,
  and its question and answer go with the user's next message, marked as an
  explanation they read, 4 KiB at most, the end cut and said. Unpinned before
  that message, nothing goes. After it, it is in what the model read and the
  mark stays. If that message is stopped or does not arrive, the pin is as it
  was before it. The message is shown as its writer wrote it.
- Without room in the VM for a copy, the page says so and offers to ask it in
  the thread. It never does that by itself.

The copy is what makes this cheap here: the model's server has read the same
conversation, and a copy takes milliseconds. A second request with a list of
"related questions", as other pages do, was looked at and left out: it costs a
turn of the model each time, read or not.

## D9. What to say next

- At every level the model may end with one line `[reply] ...`: what the user is
  likely to write next, in the user's words, when there is one likely thing.
  The agent takes it as in D8, 120 characters.
- It shows in the empty message box where "Write a message" stands, dimmer than
  text, with "Tab" beside it. **Tab writes it, Enter sends it**: two presses, so
  nothing is sent by who only meant to leave the box.
- Tab takes it only while the box is empty and has the focus. Escape puts it
  away, and Tab then moves on as always; Shift+Tab always moves back. A screen
  reader hears it as the box's description. On a phone a button writes it.
- It is a cell's text: one line, without control characters. It goes to its own
  task only. It is never offered where a card waits for an answer: a cell must
  not put words of consent in its owner's box.
- It goes with the next message, whatever that is, and is not in the
  conversation the model reads.

## D10. Going deeper into what one points at

The owner: pressing a thing that can be explained, such as a concept, should let
one ask for more about it.

What others do, read on 31 December 2026:

- [Gloss](https://github.com/aayushch/gloss) puts the answer right under the
  sentence that was selected, and it folds.
- [Digress](https://github.com/NeejWeej/digress) opens a branch beside the text, with a mark
  where it began.
- [Rabbit Hole](https://danielivanov.me/blog/building-a-rabbit-hole) has the model
  mark the terms. Its author found that the marks steer what is asked, that many of
  them make the answer harder to read, and that any text must be selectable besides.
- ChatGPT quotes the line in the next message, and
  [the answer lands at the end](https://askquiri.com/guides/chatgpt-side-questions),
  away from the place that raised the question.

So here:

- **Any text of an answer can be asked about.** Selecting it shows one small button
  beside it, "Explain". On a touch screen it comes above the system's own menu.
- **One press is enough on what is a thing already:** a term in bold, a name in
  the first column of a table, a box, a bar or an item of a drawing. The page knows
  these by itself, so they cost no tokens and nothing is asked of a small
  model. They show it by the pointer and a dotted line on hover, not before: an
  answer full of underlines is harder to read. A drawing that opens a detail when pressed
  has the button in that detail.
- **The explanation comes under the paragraph** that it is about, folds, and moves
  nothing above it. It is the block of D8: a copy of the task's cell answers,
  the thread knows nothing of it, and pinning makes it count.
- The copy is asked with the exact words and the paragraph around them, 1 KiB at
  most, and has read the conversation. It is told to explain that alone, for
  the question that was asked, in the language and at the level of the reader.
- **Deeper:** within an explanation one can ask again, three deep. A line says
  the way there ("Spring Boot › Actuator › health") and each part goes back. Closing one
  leaves the reader where they were.
- The button's box also takes a question of one's own about what is selected;
  Enter alone means "Explain".
- One explanation at a time for a task. The same words of the same answer show the
  one there is, and ask for no other.

Marks written by the model, and a side panel, are left out: the first for the reasons
above, the second as it takes the eye off the line and has no room on a phone.

## Risks

- **A small model ignores the form.** Then the page shows all (D1).
- **A false correction** is shown as strongly as a true one. It says what it
  replaces, so the reader can judge, and the first answer is still there.
- **Poor options or suggestions** are worse than none. 4.1 counts how many of 20
  are of use, and each goes out on its own if they are not.
- **Quick hides what mattered.** D5, and the fold says that there is more.

## Order

1. The words, the level and the mark of a correction in the agent. 2. The page:
levels, fold, actions, corrections. 3. What to say next, then what to explain.
4. The list. 5. The comparison.
It waits for the second part of `add-web-chat` 5.1, which changes the same files.
