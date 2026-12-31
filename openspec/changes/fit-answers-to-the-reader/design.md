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

- the level is Quick;
- the answer has ended, so that nothing being read moves away;
- the first paragraph is text, of 400 characters at most, and what follows is
  longer than 200.

Otherwise the answer is whole, as today. So a model that ignores the instruction
costs its reader nothing. What is folded says how much it is ("12 lines more"),
is found by the browser's search, and is copied with the rest.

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
- It is remembered in the browser. A guest of the local network has their own.
- Quick must not make an answer less true. Whole sentences, with their "not" and
  their "unless": a style that drops words saves little and is harder to read for
  who is in a hurry, who is the one it is for.
- Quick shortens the answer, not the work: steps, checks and thinking stay.

## D3. Shorter, and more detail

An answer has two actions. **More detail** unfolds it if it is folded, which
asks nobody. Otherwise both send a message of the page's own ("the same in two
sentences", "the same with its detail") at that level. The first answer stays.
No text is made shorter by anything but the model: a cut sentence can say the
opposite.

## D4. A correction cannot be missed

The agent is told: if something in an earlier answer was wrong, begin with one
line `[correction] what was wrong -> what is right`, and never correct in
passing. The agent takes a first line that begins so and prints it as a line of
its own kind, as it prints a review. The page:

- shows it over the answer, with a word and a symbol, not by colour alone:
  "Correction", what was said struck through, what is right after it;
- puts "Corrected below" with a link on the answer before it in the task;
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
in the list, two lines at most: often that is all there is to read. It is the
same paragraph as in D1 and asks no model.

## D7. How it is known to help

With `measure-chat-answers`, the same tasks at the three levels, 20 runs each:
words read before the outcome, whether the first paragraph has the right result
alone, whether what was assumed is still there, tokens and time. Quick stays only
if it gives as many right answers as Normal. And the owner uses it for some days.

## Risks

- **A small model ignores the form.** Then the page shows all (D1).
- **A false correction** is shown as strongly as a true one. It says what it
  replaces, so the reader can judge, and the first answer is still there.
- **Quick hides what mattered.** D5, and the fold says that there is more.

## Order

1. The words, the level and the mark of a correction in the agent. 2. The page:
levels, fold, actions, corrections. 3. The list. 4. The comparison.
It waits for the second part of `add-web-chat` 5.1, which changes the same files.
