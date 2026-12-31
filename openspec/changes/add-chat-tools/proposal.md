# Choosing the tools of a chat

## Why

`rhizo chat` needs a CPython built into the kernel, even for someone who only wants to talk to a model: without `RHIZO_CPYTHON_SRC` it fails before its first word. Where its Python runs is also not where its files are: `write_file` acts in the agent's cell and a snippet in the module's, so neither sees the other's files, and a fork starts with a new, empty module.

## What Changes

In this order, each in its own pull request:

- **A. `--tools none`.** The agent talks and has no tools: no module, no child, no CPython. A chat that names no tools gets this too, and says so, when the kernel holds no Python.
- **B. `--tools bun`.** Tools that run in one cell started from an image pulled by its digest: JavaScript and TypeScript, and the files they work on. Nothing is compiled by whoever uses it.
- **C. `--tools python`.** The same with a Python image, in place of the CPython built into the kernel.

`rhizo web` takes the same options.

This text specifies A and B. C gets its design and requirements here before its code.

## Impact

- Specs: `control-plane` (the chat's options), `workloads` (the static agent without tools).
- Code: `cells/chat`, `cli/src/chat`, `cli/src/args.rs`, `cli/src/web.rs`; the fake model of the tests.
- No kernel change in A or B.
