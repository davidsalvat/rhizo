# Tasks

## 1. A chat without tools

- [x] 1.1 The agent offers the tools it is given, or none (D1); verify `cargo test -p rhizo-chat`
- [ ] 1.2 `--tools none` for `rhizo chat` and `rhizo web`, and without Python in the kernel (D1); verify `cargo test -p rhizo-cli` and `cargo xtask test --only control` with and without CPython
- [x] 1.3 `docs/demo.md` says how to talk to a model with nothing compiled but Rhizo; verify the commands on a kernel without CPython

## 2. Tools in one cell from an image: Bun

- [ ] 2.1 Its design and requirements in this change, approved before any code

## 3. The same for Python

- [ ] 3.1 Its design and requirements in this change, approved before any code
