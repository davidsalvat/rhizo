# Design

Read on 31 December 2026: OpenAI's page on
[the thinking of gpt-oss](https://cookbook.openai.com/articles/gpt-oss/handle-raw-cot),
Ollama's on [thinking](https://docs.ollama.com/capabilities/thinking) and its
source (`openai/openai.go`, MIT), and the README of `llama-server`.

## D1. One shape, made at the gate

The servers differ in one name, which goes both ways:

| Server | Its thinking, in an answer and in a message given back |
|---|---|
| Ollama, and the convention OpenAI asks servers of gpt-oss to follow | `reasoning` |
| `llama-server` | `reasoning_content` |

**The gate translates, not the agent**, because it is the one piece that knows
which server it talks to, it reads and writes both ways already, and there is
one of it. In the agent, each agent would need it, and one saved in a snapshot
would keep the servers of its day. The page knows no model at all.

An agent that asks with `"stream": true` gets the pieces OpenAI's interface has
(`data: {…}` lines, then `data: [DONE]`), built anew, with only:

- `reasoning`: some thinking;
- `content`: some text;
- `tool_calls`: each call once and whole, put together by the gate;
- `finish_reason`: at the end.

In the messages an agent sends, the gate reads `reasoning` too, and writes it
with the name that server used last for that path; if it used none, it is left
out.

- A server that answers whole is given to the agent as one piece of each.
- **A model that sends no thinking looks as today.** One whose server leaves its
  tags in the text (`<think>`) shows them as text: which tags mean what is the
  server's to know, and both have a setting for it.
- Without `"stream": true` the answer is whole, as today, and has no thinking.
  So the CPython agent does not change.

## D2. What the agent prints

Its output is lines, and stays so. Text goes out as it comes, without waiting
for the end of its line. A line of thinking starts with `\x1ethink `. That
character starts the agent's other marks already, and is taken out of whatever
comes from a model or a tool. An older `rhizo` skips a mark it does not know,
and shows the text by lines, as today.

It is the agent's word, as its tool lines are: a cell can print anything as
thinking. The page says what the cell printed.

Between its first and last word, an answer is printed as it is. The blanks
before the first are left out, and those at the end wait for another word.

**A tool call written in the text.** Some models do it, and the agent makes it a
real one. To know, it has to read it all. So with tools, a text that starts with
`{`, `<` or a fence of code waits for its end, as today. One that has a call
further on is shown up to its end, and then the call is made: what was said
stays above the step. Without tools nothing waits.

Text that comes together with tool calls, which is dropped today, is shown too.
So an answer is a list in the order things came: thinking, text, steps.

## D3. From the cell to the browser

The kernel sends what a cell printed within 10 ms. `chat/session.rs`
holds the last line until it ends; now it also gives what came of it, once its
start says what it is: at its first character, unless that is a space or the
mark. No character is given in parts.

To the browsers, a line that goes on is
`{"more": {"task", "n", "at", "text"}}`: the text that follows the first `at` of
line `n`, counted as the browser does (UTF-16).
One that has more already, because it asked for the task meanwhile, takes only
what it lacks. Sending the line again each time would grow with its square.

## D4. What one sees

**The page.** "Thinking" with its seconds is a line that opens. Closed at first;
opened, it shows the thinking as it comes and stays open for that answer. Once
the text begins it says "Thought for 12 s" and still opens. Above the thinking,
always: "What the model wrote before answering. It may be wrong, and it is not
the answer." It is text as it was written, without marks, in the colour of what
is secondary: nobody takes it for the answer.

OpenAI advises not to show the raw thinking of gpt-oss to end users, as it may
have harmful content or the instructions given to the model. Here the person
runs the model, and its instructions are in this repository. They asked to see
it. It is closed until opened, and with `--lan` whoever has the password can
open it, as all else.

The view follows the answer when it is at the bottom and stays where it is
otherwise, as today.

**`rhizo chat`** writes the words as they come. For thinking it says
`[thinking]` once each time it begins. All of it in a terminal, where nothing
folds, would push the conversation away.

## D5. What goes back to the model

OpenAI's page: thinking that led to a tool call goes back with it until the
model gives its answer, and after that it is dropped. Ollama takes it in
`reasoning` and does the rest. So the agent keeps the thinking of a turn with its
messages, sends it with each request of that turn, and takes it out of the
conversation when the answer is whole or the turn fails.

`llama-server` can keep the thinking of every turn for the models whose template
wants it. Not done: it fills the context, which on the owner's card is short.

**What is kept of it.** In the agent, nothing after the turn: a fork and a
suspend wait for the end of a turn, so no conversation they copy has any. The
memory it used is not wiped. In `rhizo web`, with the conversation, as long as it
runs. In no file.

## D6. A cell that sends without end

Nothing new opens; each stretch has its bound, and three change:

| Where | Bound |
|---|---|
| Model's server to the gate | 1 MiB of thinking, text and calls together, **counted without what wraps them**, which is some 200 bytes a word; 64 MiB with it; 1 MiB one piece; an hour |
| Gate to the agent | the same 1 MiB, counted by the agent too |
| Cell to the host | as today: 1 MiB kept, 2 MiB waiting in the kernel, and the cell pays the time |
| A line in `rhizo web` | as today: 64 KiB, and it goes on as another |
| A task in `rhizo web` | as today: 1 MiB and in the page 256 KiB, a line counting 64 bytes more than its text. **Thinking is dropped first, the oldest before**, so it never pushes out what was said |
| Changes for slow browsers | as today: 4 MiB |

A piece is a change, as a line is. What the kernel sends of a cell at once makes
one piece at most, beside its lines. So a cell that prints a letter at a time
makes no more changes than one that prints empty lines makes today.

A model that repeats itself ends at 1 MiB, and Stop ends it before. When a
server says that it stopped at its limit (`finish_reason` `length`), the agent
says so below the answer.

## D7. When it breaks half way

- **Before the first byte of an answer**, the agent asks once more, and only
  once (`add-web-models`, 1.1): the gate may be starting again.
- **After it**, never: the words shown stay, the agent says `[agent] the model
  failed: the answer was cut`, and the turn is forgotten, as each that fails
  today. The model does not see the half answer in the next question. A call
  that did not come whole is not made.
- **The browser's connection**: it connects again and gets the whole state.
- **Stop** ends the cell, as today. The gate closes the connection to the
  server, which stops the model.

## D8. What it costs

Measured on 31 December 2026 with what is in main and a cell that prints "words"
a thousand times: x86_64 under QEMU **without KVM**, over the serial line, and
beside other work, so times are longer than on a user's machine.

| | |
|---|---|
| One write of a word, in the cell | 2 µs when they follow each other, 36 µs after a sleep of 20 ms (the longest, 9 ms) |
| Words 20 ms apart, as seen by `rhizo run` | one by one, 20.2 ms apart; 21.2 ms at the 99th in a hundred |
| Words 5 ms apart | one by one, 5.1 ms apart; 8.1 ms |

A model that writes 50 words a second leaves 20 ms between two. So the cell adds
nothing that is seen, and nothing needs to be gathered on the way.

From the model's server to the reader, the agent included and the gate not,
on the same machine (task 1.3): 1000 words, each seen by itself.

| How late a word is | Middle | 99th in a hundred | Longest |
|---|---|---|---|
| Words 20 ms apart, `rhizo chat` | 0.7 ms | 3.0 ms | 5.9 ms |
| Words 20 ms apart, events of `rhizo web` | 0.9 ms | 2.5 ms | 4.8 ms |
| Words 5 ms apart, `rhizo chat` | 0.5 ms | 1.4 ms | 3.8 ms |
| Words 5 ms apart, events of `rhizo web` | 0.6 ms | 1.0 ms | 4.5 ms |

Through the gate, beside the direct way in the same VM on another day, slower in
both (middle, 99th, longest):

| | Direct | Through the gate |
|---|---|---|
| Words 20 ms apart, `rhizo chat` | 1.1, 1.5, 2.8 ms | 1.4, 1.8, 2.3 ms |
| Words 20 ms apart, events of `rhizo web` | 1.3, 1.7, 4.0 ms | 1.6, 2.0, 2.3 ms |
| Words 5 ms apart, `rhizo chat` | 0.7, 1.0, 1.2 ms | 0.9, 1.3, 1.6 ms |
| Words 5 ms apart, events of `rhizo web` | 0.8, 1.2, 3.0 ms | 1.0, 1.4, 2.6 ms |

So the gate adds some 0.3 ms to each word.

## Considered

- **The page asking the model itself.** The agent would not be in its cell.
- **The gate giving `rhizo web` a copy of the pieces**, past the cell. Faster by
  a few milliseconds, but the page would show what the agent had not yet read,
  and a saved or joined cell would have none.
- **A message of the control protocol for pieces**: the output is one already.
- **Thinking as a tool's step**, with no new mark: the page would call a step
  what is none, and `rhizo chat` would print it all.

## Risks

- **More of a hostile model's text reaches the page**, by one more way. It is
  text as the rest is, and the hostile test takes it in.
- **A half line changes what it is** when more of it comes: `**` alone is text
  and then bold. Only the last part is drawn again, as today.
- **Servers differ in how they send calls in pieces**: by index, whole, or with
  the arguments apart. The gate puts together those of Ollama and
  `llama-server`, as they send them today, and fails the answer otherwise.
