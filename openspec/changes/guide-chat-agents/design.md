# Design

What is said of OpenCode was read in its git at commit `8610528310d1033fefdaa2a27bd6b7443680229b` (31 December 2026): `packages/core/src/plugin/optimize.ts`, `plugin/system-prompt/`, `session/runner/llm.ts` and `session/runner/prompt/system.txt`.

## D1. A copy that knows where it is from, not a submodule

`cells/chat/words/opencode/` holds the files we use as they are there, its `LICENSE`, and `SOURCE`: the repository, the commit, and the path and git object of each file, of those beside them that we do not use too.

`cargo xtask opencode` reads the newest commit of its default branch, writes those files and `SOURCE`, and shows what changed. `--check` changes nothing and fails if there is something new, a new file beside the ones we use included. The weekly job runs it and opens an issue with the difference.

A git submodule was looked at and is not used:

- It names a commit too, and does not move by itself: somebody must still update it.
- `git pull` does not bring it unless each user asks git for it, and a build without it would fail.
- It brings 18,319 files for two that we use.

What it must not do is change by itself in what a user runs. These words tell an agent what to do: whoever can write in that git would write in ours, without anybody reading it. So the search is automatic and the change enters by a pull request, as any other. Who updates Rhizo with `git pull` gets it with that.

## D2. What we take, and how it is made ours

OpenCode writes for an agent that programs in a user's folder. Of `gpt.txt` and `system.txt` some parts are of tools and messages that we do not have, and a small model that reads of a tool calls it.

The command (`xtask/src/words.rs`) holds for each file which sections are taken, by their headings, and which words are replaced:

| Section | In Rhizo |
|---|---|
| Opening line | taken, with "Rhizo" and what a cell is |
| Harness | only that answers are Markdown; `<system-update>`, background results and parallel calls are not ours |
| Communication, Final Answer | taken |
| Intermediate Commentary | left out: what the agent prints between calls is no channel of ours |
| Working in codebases, Delegation | left out |
| Autonomy | taken |
| Destructive actions | left out: it is about a user's files and git, and a cell holds copies |

After it come our own words: the tools of the cell, how to go about a task (`HOW`), and what the page shows, formulas between `$$` included.

The command writes the result, `words/gpt.txt` and `words/base.txt`, which are committed and which the agent holds: what a model reads is seen in the difference of a pull request. A host test makes them again and compares. A section that a rule names and that is no longer there is an error, not a gap.

The agent chooses as OpenCode does, by the name of the model: one that holds "gpt" gets `gpt.txt`, any other `base.txt`. More files come when a model we use has one.

**Bound**: 3 KiB each, our words included. Ollama gives a model 4,096 tokens by default on cards under 24 GiB, and these words are read with every message.

**They stay if they help.** The comparison of `add-chat-tools` (varied tasks that a program checks, three times each, per model) runs with the words of before and with these. A section that makes it worse is taken out there, with the figures here.

## D3. Repeated calls

The agent keeps, for the message it works on, a digest of each call (tool and arguments as canonical JSON) and of its result.

- **Second equal call with an equal result**: the result says so: "the same call gave the same result before".
- **Third**: it does not run. Its result says that it was not run and why, and the review of D4 comes at once.
- The same call with another result is no repetition: a file may have changed, or a snippet counts. Nor is it after a call that is new or gave something new: that may have changed what it reads. Calls that take turns with each other bring nothing new, and are found.
- What tells calls apart is a digest of 64 bits. Two that share one by chance would cost the model one call.
- **Three errors in a row whose first line is equal** (the last one of a Python traceback) count as a repetition, whatever the calls were.

OpenCode asks the user at three equal calls. Here the review comes first, and nobody has to be there.

## D4. The soft limit and the review

**When.** Each tool has one more optional argument, `calls_left`: how many more calls the model thinks it needs. It is a few tokens in a call that is made anyway, and no request of its own. The first one given sets the limit: that number and half again, plus 2, and never under 4 nor over half of the hard limit. Without one it is 8. A later one changes nothing: a model does not give itself more.

A round counts 1, and 2 if its call failed or was repeated. So a long task that goes well has room, and one that is stuck is reviewed early.

**What.** One request, which is not part of the conversation and is not made when no call could follow it: all that was said and done so far, and at its end the request for a review. It asks, in 120 words at most and without calling tools:

- what was asked, and whether the work still goes there;
- what the attempts have in common;
- where it was lazy: guessed in place of working it out, took something as true without looking, ignored an error, tried the same again;
- two other ways to go on, the most direct first.

It asks not to answer the task and not to guess its result: the review does not know it, and says so. What comes, up to 1 KiB, is added to the conversation as "A review of your work so far, not from the user", and the work goes on.

**What it costs.** The review begins with exactly the bytes that the model's server has read already, tools included, so it reads only the question at its end; the next request again begins with the same. Nothing before is changed for it: neither the tools, nor the instructions, nor how much the model is to think, as each would make the server read it all again. It is one of the message's requests. At most two for a message: after one, the soft limit is as far away again as it was.

A tool called in a review does not run, and a review that fails or says nothing is left out: the work goes on.

A second form is measured with it: a request with its own instructions and only the task, the calls and their results cut short. It sees the work with other eyes, and a server that keeps one conversation must read ours again after it. The first form stays unless this one answers clearly more tasks.

**On the page and in the terminal** it is a line of its own kind (`\x1ereview `), folded as the thinking is: whoever reads sees that the way was questioned and by whom.

## D5. The hard limit

30 requests for a message, retries and reviews included, and `--steps N` (4 to 200) for `rhizo chat` and `rhizo web`. The last one offers no tools and asks for what was done, what is missing and what to do next, as OpenCode's does. That is in `add-chat-tools` already with 8, which this replaces.

30 comes only once an answer with Bun's tools can be stopped from the page: until then nobody could end a long one.

Of the 30, 7 at most ask again as a call could not be read (`add-chat-tools`): the last of them is the message's last request.

What a conversation may hold does not grow. When a round of calls would pass its bound, that round is left out and the agent goes to its last request at once, which says so. A model whose own window is full is not seen by this: Ollama cuts the start of the conversation without a word.

## D6. Risks

- **A model may fill `calls_left` with anything.** The bounds hold, and a wrong number only moves the review.
- **A review may send good work astray.** It is told not to decide, and the comparison counts tasks that were right without it and wrong with it.
- **Text of a tool's result reaches the review** as it reaches the model already. It gives the agent no right it does not have: its cell and its limits are the same.

## D7. Answers that do not end

The owner's model (gpt-oss 20b, a changed one) wrote `000\,` without end in place of a number of 27 digits. D3 sees calls, not text, and the only bound was 1 MiB for an answer: a long time of a card.

- **Going round** is that the last 4 KiB of the text, or of the thinking, are one piece at least four times: a piece of 1 KiB at most. It is looked at after each KiB. That is some 1,000 tokens after it began, a few seconds. Nothing is guessed from how alike the words are: a table whose rows differ in a number is not stopped, and a loop that counts is only stopped by the next bound.
- **What is done.** The connection closes, by which the model's server stops too. The user reads that it was stopped, and the model is asked once more, with the reason and without what it wrote, which could lead it into the same again. It is one of the message's requests. If the second goes round too, it stays as the answer, without its last 4 KiB.
- **128 KiB** of text and thinking is the most of an answer that comes in pieces, some 30,000 tokens. What came is the answer. It is not sent to the server as `max_tokens`: some refuse a number larger than their context.
- A user who asks for 5,000 equal letters does not get them in an answer.

**Reasoning in the answer.** The same model wrote its reasoning as its answer after a call. Nothing in what comes from its server tells where the answer begins, so the agent does not guess. The instructions ask to keep it apart, and to say what was rounded, left out or taken for granted. Whether that helps is for 4.1.

## D8. Answers that are none, and notes inside the turn

What other agents do was read in their code on 31 December (OpenCode, Codex, Gemini CLI, Qwen Code, Cline, Roo Code, Goose, Aider). Taken from it:

- **One more try, for one more reason each.** Ollama itself ends an answer in which one token comes more than 100 times in a row, with the error "token repeat limit reached". The agent took it for a server that failed and gave up the turn, before D7 could act. It now counts as going round. An empty answer, which was shown as "(no answer)", is asked for once more too. They share one try a message with D7, so a model that never answers costs one request more, not several.
- **The agent's notes go at the end of the last tool's result**, not in a message of their own in the user's place: the call to try again, the round, the lack of room, the review and its question. For gpt-oss, Ollama's template gives back only the thinking after the last message of the user, so each note took from the model what it had thought in the turn. One author measured the same with vLLM: with a note as the user's, 27 of 30 contexts that failed told the calls instead of making them; at the end of the result, 12 of 30. After no result, as at the start of a turn, the note stays a message. A result can imitate a note, so a note grants nothing: it only asks the model to go on.
- **What the server has read already** stays as it was up to the last result, which it reads again with the note.

Not taken: a test of how alike sentences are, or another model as judge of loops. Qwen Code took all of that out, as it ended turns that were going well. No penalty for repeating, which harms digits and code. Whether the notes and the sampling values its maker gives for gpt-oss help here is for 4.1, one at a time.

## D9. Order

1. D1 and D2 can begin now. 2. D3. 3. D4 and D5 after Stop with Bun's tools. 4. The comparison, before which no figure of these is given.
