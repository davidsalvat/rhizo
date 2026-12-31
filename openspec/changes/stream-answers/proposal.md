# Answers word by word, with the model's thinking

## Why

An answer comes whole today: `agent` waits for the model's last word before it
prints the first. With a model on one's own computer that is tens of seconds of
an empty page. The owner asked for answers written as they come, and for the
"Thinking" line to unfold and show what the model thinks meanwhile.

Models send their thinking apart from the answer, and each server names it its
own way. Rhizo drops it today. It has to come in one shape, whichever the model.

## What Changes

- **The gate** (`add-web-models`, D1) asks the model for its answer in pieces and
  gives the agent one shape for all: thinking, text, tool calls and the end.
- **The agent** prints each piece when it comes, the thinking marked as such. It
  gives the thinking back to the model between the tool calls of a turn, as the
  makers ask, and drops it at the answer.
- **`rhizo web`** shows the words as they come. "Thinking" unfolds; closed until
  one opens it, and still there after the answer.
- **`rhizo chat`** prints the words as they come, and says that the model is
  thinking without showing it.
- An answer cut half way keeps what came, says that it was cut, and is not asked
  for again on its own.

### Out of scope

- The CPython agent: its answers stay whole.
- Choosing how much a model thinks.
- A summary of the thinking.
- Thinking kept for the turns that follow.

## Capabilities

### New Capabilities

- `streamed-answers`: how the words and the thinking of a model get from its
  server to the person, and what bounds them.

## Impact

- `cli`: the gate, `chat/session.rs`, `web/tasks.rs`, `rhizo chat`, the page.
- `cells/chat`: the request and its answer, and what it prints. After the second
  pull request of `add-chat-tools` for Bun, which edits the same crate.
- No change to the kernel, the control protocol or the snapshot format. No
  dependency.
