# A web page to work with an agent in a cell

## Why

`rhizo chat` is a terminal: one branch on the screen at a time, branches as
numbers, and no way to see the files an agent made. The owner wants what a
desktop coding agent gives: the conversation, its branches as a tree and its
files side by side, for their own computer and for people on the same local
network. Nothing of it may be reached from the internet.

## What Changes

- **`rhizo web`**, a command of the host beside `rhizo up`, with the arguments
  of `rhizo chat`. It serves one page and prints the link that opens it.
- **The page**: the conversation with each tool call and its result; the
  branches as a tree, to fork, switch, suspend, resume and end; the files of a
  branch and what changed in them since its fork.
- **This computer only by default** (127.0.0.1), entered by a link that works
  once.
- **The local network only with `--lan ADDRESS`**, a private address, always
  with TLS and a password.
- **One conversation logic**: what `rhizo chat` does moves out of its terminal
  code, and both use it. `rhizo chat` prints what it printed.
- **Two read-only requests in the control protocol**: a cell's files listed,
  and one of them read. The protocol can write a file and not read one.

### Out of scope

- Accounts, or different rights for different people.
- Any address that is not private, a name in DNS, IPv6, a certificate of a
  public authority.
- Keeping the conversation shown on the page after `rhizo web` ends.
- Changing files from the page, or downloading them.
- Answers shown word by word: the agent prints each answer whole.
- Starting the agent from a container image (another change). The page starts
  what `rhizo chat` starts.
- The files of module children (design D8).

## Capabilities

### New Capabilities

- `web-chat`: the page, how one gets in, and what it keeps out.

### Modified Capabilities

- `control-plane`: the files of a cell, read by the host. A new protocol
  version, its number still to be reserved by the coordinator.

## Impact

- `cli`: `chat.rs` (its session moves to `chat/session.rs`), a new `web.rs`
  with its parts and its page under `web/`, `args.rs`.
- `crates/rhizo-control` and `kernel/src/control/apply.rs`: the two requests;
  `kernel/src/cell/ops.rs`: one function beside `write_file`. No change to
  `rhizo-fs`, `rhizo-abi`, the snapshot format or the shared types of the cell
  host.
- One new dependency of the host tool, `rcgen` (design D5).
- Hotspots: the control protocol version, `docs/security.md`.
- No benchmarked path of the kernel changes; `chat.turn_us` guards the session
  that moves.
