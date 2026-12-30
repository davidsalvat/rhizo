# The static chat agent in Rust

## Why

`rhizo chat` runs `cells/c/chat.c` by default. It reads what a model answers, HTTP and JSON, with C of our own. A memory error there gives whoever writes the answers the agent's cell: its conversation, its files and its handles. Nothing tests the readers against hostile answers, and nothing bounds what an answer may take.

## What Changes

- The agent is a Rust program with the standard library and no `unsafe` of its own (`cells/chat`), linked statically with musl. It sends the same requests, byte for byte, and prints the same lines.
- What an answer may take is bounded; past a bound the turn fails and says so, and the conversation goes on.
- Property tests on the host for both readers.
- `cells/c/chat.c` goes. `rhizo_mod.h` stays: `rhizo-mod.c` and `exec_wc.c` use it.

## Impact

- Specs: `workloads` (the static chat agent).
- Code: `cells/chat` (new crate `rhizo-chat`), `xtask` (its build, crate rules), `rust-toolchain.toml` (two more targets, 39 and 29 MB to download).
- No kernel change.
