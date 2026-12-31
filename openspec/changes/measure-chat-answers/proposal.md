# Measure what a chat's tools and words are worth

## Why

A chat offers tools in JavaScript or in Python, and tells the model in some words how to use them. Both were chosen by reading some conversations. Nobody knows which language a given model does better with, or whether the words help. Words that do not help still cost each request time, and may do harm.

## What Changes

- **One command**, `cargo xtask questions --llm URL --model NAME`: 30 tasks, three times each and every time in a new conversation, through `rhizo chat` in a VM of its own. It compares the two languages, or two texts of instructions given as files.
- **Answers are checked by a program**, never by a model.
- It counts right answers, and beside them time, tokens, requests to the model, repeated calls and failures. Conversations that went wrong are kept whole, to be read.
- Words stay only if a run shows that they help (design D6).

It needs a real model, so it runs on a user's machine and not in CI. CI runs its tests with a fake one.

## Impact

- Specs: `comparisons`.
- Code: `xtask` only. No change of the kernel, of `rhizo` or of the agent.
- The words can be compared with Bun's tools at once. The languages wait for `--tools python` (`add-chat-tools` 3.4).
