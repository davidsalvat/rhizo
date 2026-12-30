# Tasks

## 1. The agent

- [ ] 1.1 Crate `rhizo-chat` (`cells/chat`): the JSON reader and writer with the bounds of D4; verify `cargo test -p rhizo-chat json` with the properties of D5
- [ ] 1.2 The HTTP reader with its bounds; verify `cargo test -p rhizo-chat http` with the properties of D5
- [ ] 1.3 The conversation, the tools and module `python` (D2, D3, D6); verify `cargo test -p rhizo-chat` and the comparison of D3 with `chat.c` on Linux, its result in the pull request
- [ ] 1.4 `xtask` builds it for the cells' architecture and the control kernel holds it as `chat`; `cells/c/chat.c` goes; verify `cargo xtask check` and `cargo xtask test --only control` on x86_64

## 2. Figures and documents

- [ ] 2.1 The figures of D7 before and after on machines with KVM; verify they are in this design and the pull request
- [ ] 2.2 `docs/demo.md`, `bench/README.md` and `AGENTS.md` name the new program; verify `cargo xtask check`
