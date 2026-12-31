# Tasks

Section 1.1 is begun; the points at the end of `design.md` can still change.
Each task is a pull request. The sections are independent for the user: after
each one, what there is works.

## 1. Local models

- [ ] 1.1 The gate (D1), in two pull requests: first the process, its socket and its list with their host tests, then `rhizo chat`, `rhizo web` and `run python-agent` going through it; the path of `--llm`'s address is kept, which is cut today. Verify: host tests of each bound, of a request with other fields and another model, of an `Origin`, of an agent that goes away, of a gate that ends and is started again, of the path unused for longest, and that the answer to a path that is part of another's is the one to a path of nobody, byte for byte; a property test that no bytes make it panic or send anything without a path; the `control` step holds a conversation with a tool call through it, goes on with it by `rhizo chat N` after its `rhizo chat` ended, and has the cell of one conversation ask for another's path and learn nothing; the pull request says what it adds to a request, measured with the fake model.
- [ ] 1.2 The rights, the second confirmation and the records (D2). Verify: host tests that a session of the network kind gets 403 for each command that administers, with its content unread; that a number works once, for a minute, and for its session and action; and that with an audit log that cannot be written nothing is done.
- [ ] 1.3 The list (D3) and what fits (D4). Verify: host tests against pretend servers (Ollama's answers as documented, names only, a short context, a hosted model in the list, without end, markup, no answer) and a pretend `nvidia-smi` (one card, two, none, words for numbers, one that never ends); Playwright tests of each line of both tables.
- [ ] 1.4 Choosing for a new task and within a conversation (D5). Verify: the `control` step has two tasks with two models at once, and changes the model of one, whose new model gets the whole conversation in the same cell; a change during an answer is refused; Playwright tests with the pretend server.
- [ ] 1.5 Unloading (D6). Verify: host tests for a model not used, one used, one answering, and a task that begins to use it between the two requests.
- [ ] 1.6 Tried by the owner with Ollama and their card. Verify: two models that fit, two that do not, one unloaded during an answer, and a model changed after a tool call; what D4 said beside what `ollama ps` says after loading, for five models, and its guess corrected; written in the pull request.

## 2. Hosted models by key

- [ ] 2.1 Keys and providers (D8). Verify: host tests against a pretend HTTPS provider of the file's mode, of an error that quotes the key, a redirect, a certificate of nobody and a list without end.
- [ ] 2.2 The gate to a provider, the acceptance (D9) and the limit (D10). Verify: host tests of the limit with six copies at once, with an answer that never comes and one that counts nothing, and of a task not accepted; the `control` step looks for a known key in the page's answers, the logs, the audit log, the arguments and a snapshot, and finds it only in its file and at the provider.
- [ ] 2.3 The page of both, and the guide: what leaves the computer, what the limit does not hold, a key only for this, with a limit at the provider. `docs/security.md`: the gate, the keys and who administers. Verify: Playwright tests of the acceptance, the count and the limit reached; `cargo xtask check`.
- [ ] 2.4 Tried by the owner with a key. Verify: a conversation with a tool call and the count beside what the provider shows, with two providers.

## 3. A ChatGPT plan

- [ ] 3.1 Tried first, by hand and outside the repository, by the owner: whether the browser of their Windows comes back to 127.0.0.1 in WSL2, and whether one question with a function is answered. Verify: the result in this design. If it cannot be, this section ends here.
- [ ] 3.2 The sign-in, its file, its renewal and signing out (D11). Verify: host tests against a pretend OpenAI: another `state`, another `nonce`, a bad signature, permission not given, two renewals at once, and a stop between the renewal and the file.
- [ ] 3.3 The gate to the Responses API, and the page. Verify: host tests that a conversation with tool calls goes and comes back whole, and of a plan used up; the owner's own conversation, in the pull request.
