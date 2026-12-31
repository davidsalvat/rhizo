# Tasks

## 1. The command

- [x] 1.1 The relay of D1, tested with the fake model: an answer passes unchanged as it comes, tokens are counted and that piece is taken out, the words are exchanged, an unknown system message stops the run, and the exchanges of the relay never reach the model; verify `cargo test -p xtask questions`
- [x] 1.2 The tasks of D2 with their files, checks and two solutions each; verify that both solutions of every task agree, in the job that tests the tools' servers
- [x] 1.3 The counts of D4, the files of conversations that were not right, the order and going on of D5, and the rule of D6; verify host tests with made-up results, the examples of D6 among them
- [ ] 1.4 The whole of it through `rhizo chat --tools bun` in a VM, with a fake model that gets some tasks right; verify a run of three tasks by hand, its table in the pull request
- [ ] 1.5 `docs/demo.md`: how to run it, and how long it takes; verify `cargo xtask check`

## 2. The runs

- [ ] 2.1 The short run of D8, on the owner's machine; verify its table, and that its time was near the one told
- [ ] 2.2 The words with Bun's tools (D8, 1 and 2), on the owner's machine; verify the tables are in this design, and that the agent's words are what the owner decided on them
- [ ] 2.3 JavaScript against Python (D8, 3), after `add-chat-tools` 3.4; verify the table is in this design
