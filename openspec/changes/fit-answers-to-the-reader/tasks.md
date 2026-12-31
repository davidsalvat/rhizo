# Tasks

## 1. The agent

- [x] 1.1 Outcome first in the instructions, and the sentence of each level with its message (D1, D2). Verify: the agent's tests: what the model reads at each level, that the talk before it is the same bytes, and that an unknown level is refused.
- [x] 1.2 The line of a correction (D4). Verify: the agent's tests: a first line that comes in pieces, one in the middle of an answer that stays text, one that is too long, and one with control characters.
- [x] 1.4 That what may have changed was not looked up is said (requirement "What the model cannot know"). Verify: the agent's tests of what the model reads.
- [x] 1.5 What was asked (requirement of that name), from six answers that the owner sent: a greeting, a quotation, a century of figures, a joke, an explanation and a sum of ages. Verify: the agent's tests of what the model reads; what a model makes of it is seen in 4.1.
- [x] 1.3 The language of the user in all of an answer, titles, slides and drawings too: in the instructions, and after each message of the page, as a small model mixed two languages. Verify: the agent's tests of what the model reads.

## 2. The page

- [x] 2.1 The level in `say` and `new`, checked by the server, for guests too, and remembered (D2). Verify: host tests with each value and a wrong one; a browser test that two people have their own.
- [x] 2.2 The fold and its two actions (D1, D3, D5). Verify: browser tests that nothing that was shown is folded by itself, that a short rest opens, that agent's lines, cards and corrections are outside, that search finds folded text, and that an answer without the form is whole; with the keyboard and a screen reader's names; pictures in light, dark and on a phone.
- [x] 2.3 The correction over the answer, on the answer before it, and in the list (D4). Verify: browser tests, one with hostile text; pictures in light, dark, and without colour.
- [x] 2.4 The first paragraph in the list (D6). Verify: a browser test with a task that ends while another is open.

## 3. The terminal

- [x] 3.1 `/level quick|normal|detailed` in `rhizo chat`, for what is typed after it, and the correction as a line of its own. Verify: the `control` step.

## 3b. What comes next

- [x] 3b.1 The agent: lines `[explain]` and `[reply]` at the end of an answer taken, bounded, printed as their own kinds and left out of the conversation (D8, D9). Verify: the agent's tests: in any pieces, in the middle of an answer where they stay text, too many, too long, with control characters, and that the next request has none of them.
- [x] 3b.2 The suggestion in the box (D9). Verify: browser tests of Tab, Enter, Escape and Shift+Tab with an empty and a full box, of a task with a card that waits, with hostile text, and on a phone.
- [x] 3b.3 The options, and the explanation in a copy (D8). Verify: browser tests of the row and the block; the `control` step: an explanation comes while the task goes on, its copy ends, and without room the page says so.
- [x] 3b.4 Pinning (D8). Verify: host tests of what goes with the next message, pinned, unpinned and cut; that nothing goes otherwise.
- [ ] 3b.5 "Explain" for selected text, and the explanation under its paragraph (D10). Verify: browser tests with pointer, keyboard and touch; of text over two paragraphs, within a table and in code; that what is above does not move; a hostile answer, whose words go only to its own task.
- [ ] 3b.6 One press on terms, names in tables and parts of drawings, and going deeper (D10). Verify: browser tests of each kind, of three deep and the way back, and that nothing is underlined before it is pointed at; pictures in light, dark and on a phone.

## 4. Whether it helps

- [ ] 4.1 The comparison of D7. The table goes in this design, and what does not help goes out. On the owner's machine.
