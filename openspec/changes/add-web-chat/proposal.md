# A web page to work with an agent in a cell

## Why

`rhizo chat` is a terminal: one branch on the screen at a time, branches as
numbers, and no way to see the files an agent made. The owner wants what a
desktop coding agent gives: ask, leave, and come back when there is an answer,
with many tasks going at once, on their own computer and for people on the
same local network. Nothing of it may be reached from the internet.

## What Changes

- **`rhizo web`**, a command of the host beside `rhizo up`, with the arguments
  of `rhizo chat`. It serves one page and prints the link that opens it.
- **The page**: a list of tasks, the conversation of one with each tool call
  and its result, and what changed in its files. It speaks of tasks, not of
  cells: nobody forks, suspends or ends anything by hand. One tries several
  ideas at once and keeps one, stops an answer that is stuck, and writes notes
  on lines of a change.
- **Two modes**, comfortable and compact, of the same parts and colours.
- **This computer only by default** (127.0.0.1), entered by a link that works
  once.
- **The local network only with `--lan ADDRESS`**, a private address besides
  127.0.0.1, always with TLS and a password. Who comes in there talks, and
  administers nothing.
- **One conversation logic**: what `rhizo chat` does moves out of its terminal
  code, and both use it. `rhizo chat` prints what it printed.
- **Two read-only requests in the control protocol**: a cell's files listed,
  and one of them read. The protocol can write a file and not read one.

### Out of scope

- Accounts, or different rights for different people.
- Any address that is not private, a name in DNS, IPv6, a certificate of a
  public authority.
- Keeping the conversation shown on the page after `rhizo web` ends (the next
  change).
- Changing files from the page, or downloading them.
- Answers shown word by word, models over HTTPS, and an agent with a shell,
  `git` and a project's folder. Each is a change of its own, after this one;
  the page is made to serve them too.
- Starting the agent from a container image (another change). The page starts
  what `rhizo chat` starts.
- The files of module children (design D8).

## Capabilities

### New Capabilities

- `web-chat`: the page, how one gets in, and what it keeps out.

### Modified Capabilities

- `control-plane`: the files of a cell, read by the host. Protocol version 20
  (reserved).

## Impact

- `cli`: `chat.rs` (its session moves to `chat/session.rs`), a new `web.rs`
  with its parts under `src/web/`, `args.rs`, and the page under `cli/page/`,
  with its built files.
- CI: a job that checks the page, when it changes.
- `crates/rhizo-control` and `kernel/src/control/apply.rs`: the two requests;
  `kernel/src/cell/ops.rs`: one function beside `write_file`. No change to
  `rhizo-fs`, `rhizo-abi`, the snapshot format or the shared types of the cell
  host.
- One new dependency of the host tool, `rcgen` (design D5). The page has its
  own (design D10); using or building `rhizo` needs none of its tools.
- Hotspots: the control protocol version, `docs/security.md`.
- No benchmarked path changes: `chat.turn_us` talks to the kernel by itself. The
  session that moves is timed against the program from before (task 1.1).
