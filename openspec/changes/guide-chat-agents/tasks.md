# Tasks

## 1. Instructions from OpenCode
- [x] 1.1 `cargo xtask opencode` and `--check`, `words/opencode/` with `SOURCE` and `LICENSE`. Verify: host tests with a local git as the source: nothing new, a changed file, a new file beside ours, a file that is gone.
- [x] 1.2 `gpt.txt` and `base.txt`, made by the rules of D2 and chosen by the model's name. Verify: a host test makes them again and compares, a missing section fails, each is under 3 KiB; the agent's tests see which one is sent.
- [x] 1.3 The weekly job opens one issue, and no second while it is open. Verify: a run by hand with an old commit in `SOURCE`.

## 2. Repeated calls
- [x] 2.1 D3, without the review, which is 3.1. Verify: the agent's tests: a second and a third equal call, an equal call after something new, three equal errors.

## 3. Limits
- [x] 3.1 The soft limit and the review. Verify: the agent's tests: with and without `calls_left`, a number out of bounds, failed rounds, two reviews at most, a review that fails or calls a tool; the bytes before the review's question are those of the request before.
- [x] 3.2 30 requests, the last one at the bound of the conversation. After Stop with Bun's tools. Verify: the agent's tests.
- [x] 3.2b `--steps N` for `rhizo chat` and `rhizo web`. Verify: the tests of the arguments, and `control`.
- [ ] 3.2c The second form of the review, measured with the first in 4.1.
- [x] 3.3 The review on the page and in the terminal. Verify: the page's tests, pictures in light and dark.
- [x] 3.4 Answers that do not end, and reasoning apart from the answer (D7). Verify: the agent's tests: a short and a long piece, in the text and in the thinking, twice in a row, and answers with much alike that stay whole.
- [x] 3.5 One more try for an answer that is none, and the agent's notes at the end of the last result (D8). Verify: the agent's tests: the server's error whole and in pieces, an empty answer, both in one message, and how many messages of the user a request has after a note.

## 4. Comparison
- [ ] 4.1 The tasks of `add-chat-tools`' comparison with the words of before and of now, with and without the review and in its two forms: right answers, requests, tokens and time. The table goes in the design, and what does not help goes out. Also with the values of sampling that gpt-oss' maker gives, and a question whose exact result is too long to write, for which a right answer says what it rounded. One change at a time, 20 runs each at least. On the owner's machine.
