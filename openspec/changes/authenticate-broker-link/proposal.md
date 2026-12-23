# Proposal

## Why

The kernel and the accelerator broker talk over a plain TCP connection,
and neither knows whom it talks to:

- **The broker serves any client.** It believes the domain the client
  names, and it numbers sessions from 1 for all connections together. Any
  process that reaches its port can open sessions, spend the operator's
  API key, add text to another agent's conversation, read the answers and
  close sessions.
- **The kernel believes any broker.** Whoever holds the port gets every
  prompt and writes the answers.
- **Sessions outlive their connection.** The broker keeps them for ever,
  and a second connection can name them.
- **Caches are shared across VMs.** A hosted model's cache key depends on
  the domain's number, which starts again at each boot, so domains of two
  VMs share a cache. `llama-server`'s prompt cache has no domain at all. A
  cell can time its first token to learn whether another domain already
  used a prefix.

## What Changes

- Each side proves that it holds a key made for that VM before anything
  else is said. Nothing is served or sent before.
- Sessions belong to the connection that opened them and end with it.
- Prompt caches are kept apart by the boot of the VM and by domain.
- Without a hardware random source, the kernel refuses accelerators.

## Impact

- Specs: `accelerators` (added by `add-accelerators`), `control-plane`.
- Frames between the kernel and the broker: version 5.
- Control protocol: version 11 (`accel` carries the key). The host speaks
  10 and 11.
- Code: `crates/rhizo-accel`, `crates/rhizo-control`, `cli` (broker, `up`),
  `kernel` (the link, `accel`), `xtask` (the broker it starts).
- `rhizo-accel` depends on `rhizo-core`, for its ChaCha20.
- No cost per request: `accel.token_rtt_us` stays.
