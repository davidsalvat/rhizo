# Tasks

## 1. A chat without tools

- [x] 1.1 The agent offers the tools it is given, or none (D1); verify `cargo test -p rhizo-chat`
- [x] 1.2 `--tools none` for `rhizo chat` and `rhizo web`, and without Python in the kernel (D1); verify `cargo test -p rhizo-cli` and `cargo xtask test --only control` with and without CPython
- [x] 1.3 `docs/demo.md` says how to talk to a model with nothing compiled but Rhizo; verify the commands on a kernel without CPython

## 2. Tools in one cell from an image: Bun

- [x] 2.1 Its design and requirements in this change, approved before any code
- [x] 2.2 The server (D5, D7, D8): snippets, files, the first two stops, fresh random numbers in each copy; verify its tests with Bun 1.5.0 on Linux
- [x] 2.3 The agent's tools over a channel (D2, D5, D6), with `write_file` in parts; verify `cargo test -p rhizo-chat`, with a hostile server
- [x] 2.4 `--tools bun`: the image, memory asked before the download, a line for each slow step (D3); verify `cargo test -p rhizo-cli`, and by hand from a terminal
- [x] 2.5 Fork, suspend, a lost cell and settling (D4, D5); verify a test for each step refused and for `rhizo` killed after each, and `cargo xtask test --only control`: variables, files and a snippet after `/fork` and after a resume, and random numbers that differ between copies and branches
- [ ] 2.6 Times on machines with KVM: the first chat in a VM, the next, the first snippet, `/fork`; verify they are in this design before 2.4 and 2.5 land
- [x] 2.7 `docs/demo.md`; verify its commands

## 3. The same for Python

- [ ] 3.1 Its design and requirements in this change, approved before any code
