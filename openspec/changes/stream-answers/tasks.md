# Tasks

Each is a pull request, in this order. Nothing changes for the person until 1.3.
The shape of D1 is the one Ollama sends, so the agent and the page come before
the gate. Until 1.1 the agent takes an answer in Ollama's pieces or a whole one,
and fails one whose calls come in parts.

- [x] 1.2 `chat/session.rs`, `web/tasks.rs` and `rhizo chat` (D3, D4, D6). Verify: host tests that any cut of an output gives the same conversation as the whole, characters of several bytes included; of a browser that asks for the task between two pieces; of thinking that never pushes out what was said. A cell that prints a word at a time is in the `control` step of 1.3, with the agent.
- [x] 1.3 The agent (D2, D5, D7). Verify: `cargo test -p rhizo-chat` of each cut of D7, of a call in the text at its start and further on, of the thinking in the requests of a turn and in none after it; the `control` step with a fake model that waits between words: the first is seen before the last is sent; the cost of D8 again with it.
- [x] 1.4 The page (D4), with the guide. Verify: Playwright tests of thinking opened and closed while it comes, of the view that stays put for who reads above, and of an answer cut; the hostile test with thinking and with an answer in pieces; the time to draw an answer of 256 KiB that comes in pieces.
- [x] 1.1 The gate (D1, D6), after 1.1 of `add-web-models`: the other name for the thinking, and calls in pieces. Verify: host tests against pretend servers of both names, one that answers whole, one without thinking, calls in pieces, each bound, and a cut in every place; that the thinking goes back with the name it came with; a property test that no bytes make it panic or give a piece that is not of the shape; a request without `stream` answered as before.
- [ ] 1.5 Tried by the owner with gpt-oss on their card. Verify: written in the pull request.
