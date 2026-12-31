# Design

## D1. The standard library, with musl

D6 of `add-cell-modules` rejected Rust because it weighed `no_std` only. A probe (30 December 2026) ran one small program with the standard library in a cell, on the ordinary control kernel: directories, files, sockets, standard input and its errors. It needed nothing that the kernel lacks.

| Static program, x86_64 | Bytes |
|---|---|
| `chat.c`, glibc | 838,192 |
| The probe, Rust with glibc | 1,384,400 |
| The probe, Rust with musl | 430,112 |
| An empty Rust program, musl | 372,768 |
| The agent, musl | 481,760 |

- **musl** (MIT) comes with the Rust target `x86_64-unknown-linux-musl`, which `rustup` installs from `rust-toolchain.toml`. Linked with `rust-lld`, it needs no C compiler.
- **What it costs:** two more targets to download, 39 MB and 29 MB (AArch64). A `no_std` agent would be smaller still, but it would bring back system calls, memory and formatting of our own, with their `unsafe`.
- **Linked at a fixed address**, like the C cells.
- **AArch64** is frozen (#867). Its musl target is listed too, so its control kernel keeps an agent; it is not run there.

## D2. Its own crate

`rhizo-cells` is `no_std`, so the agent is a crate of its own, `rhizo-chat` in `cells/chat`: a library with the readers and the conversation, tested on the host, and a thin `main`.

- `#![forbid(unsafe_code)]` for the whole crate. No handle is passed over a socket: module `python` is added through `/run/rhizo/kernel` and reached at `/run/rhizo/chan/<label>`, both plain files to a program.
- It depends on `rhizo-control` only, whose `Add` frame and replies it uses in place of a copy written by hand. The agent then follows the protocol's version by itself.
- No `serde_json`: numbers kept as they were written and members in their order need two features that would then apply to every crate of the workspace, and it refuses half a surrogate pair, which Python and `chat.c` take. The reader needed is about 150 lines.
- `httparse` does not read chunks, which is most of the work.

## D3. The same behaviour

- Requests byte for byte, and the same lines: the recorded transcript is unchanged.
- **Error texts.** Many errors read otherwise in musl than in glibc and Python, and the standard library adds `(os error N)`. The agent writes them as today, from a table of the 20 that files, sockets and the kernel's replies may give.
- **A copy** finds its connections reset, and opens the one to the model and adds the module again, as today.
- **A zero byte** in what a tool gets: `chat.c` cut the text there. Now it is kept, as `agent_chat.py` does.
- **What the model makes it print** goes out as it is, but for `\x1e`, by which `rhizo` knows the agent's own marks. `chat.c` removed it from the model's answers and what it tells a tool; now it is removed from everything that is not a mark, a tool's output and the server's errors too. On a terminal, `rhizo` shows control characters as text (`safe-terminal-output`).
- **Compared before the C went:** both programs on Linux against one scripted server, 1,500 random conversations: answers whole and in chunks, cut, damaged, with other statuses, with calls of every tool, right and wrong. Requests, output, exit status and files left were the same in all. In 134 a connection was opened again, all after an answer that was not JSON (D4). After the change to `\x1e`, 1,500 more, that byte ignored: the same result, 110 with another connection. Both comparisons were made with the bounds of D4 four times as large; no conversation comes near either. What stays is the transcript and the tests of D5.

## D4. Bounds

`chat.c` has one, the depth of nesting (64), and ends when a conversation passes 4,096 messages. The agent's cell has 64 MiB, of which module `python` takes 32 at the first snippet: the agent has to do with the other 32. New ones:

| What | Most |
|---|---|
| The status line and headers of an answer, and the lines between its chunks | 64 KiB |
| The body of an answer | 1 MiB |
| JSON values in one answer | 65,536 |
| Conversation sent to the model | 4 MiB |

- **Wrong lengths.** A `Content-Length` or a chunk's size that is no number is an error, as is a chunk that does not end where its size says. `chat.c` read the first as 0 and the second not at all.
- Past a bound, or when an answer cannot be read, the turn ends with `[agent] the model failed: ...` and is taken out of the conversation, as any failure of the model today. The connection is closed and never read again, so nothing sent behind such an answer is taken for the next one. The same holds for a good answer with more behind it.
- **A call written in the text** is looked for at each `{`. Each try may read 64 levels before it fails, so a text can make the search read about 64 times its size. It stops once it has read 16 MiB in all.
- **Work without memory.** Each chunk may bring up to 64 KiB of extensions, which are read and thrown away. A server that sends chunks of one byte can so make the agent read up to 64 GiB before the body reaches its bound: the memory stays bounded and the time does not. Accepted, as today: such a server can as well not answer at all.
- **No limit of time**, as today: a small machine may take minutes for an answer, and a server that sends one byte a minute is waited for. `rhizo kill` ends the cell. `Ctrl-C` ends `rhizo chat` only, and the cell stays; the end of the input ends the agent only between answers. All of this as before.

**Memory at the bounds.** The conversation and the request are one buffer, sent without a copy. A first version allowed 16 MiB of conversation and 4 of an answer. It took 27 MiB at most on Linux, but in its cell every such conversation ended it: a buffer that grows asks for twice its size beside the old one, and a cell's memory is given when it is asked for. So the bounds came down, not the cell up. 4 MiB is about a million tokens, more than the models it is used with take.

Tried in its cell on `microvm` with module `python` added (so with 32 MiB left), 3 to 3.75 MiB of conversation, and an answer at its bound in 13 shapes: lists, objects and texts of tiny values, escapes, invalid bytes, and a call's arguments of each kind, as a text and as an object. The agent answered the next message after every one. The most memory seen was 16.8 MiB, for arguments that are an object of tiny lists; it is read from outside while the agent runs, so a short peak may be missed, but none passed the 32 MiB, which would have ended the agent.

## D5. Tests

On the host, for both readers:

- **Any bytes, and valid answers damaged** (cut short, bytes changed, sizes changed, nested deeper): a value or an error, never a panic. Sizes stay within D4.
- **Any value** written and read again is the same.
- **HTTP split anywhere** between reads gives the same answer as whole, sent with a length or in chunks; cut anywhere, a lost connection.
- **Conversations** against a scripted server: each kind of hostile answer with a second answer behind it, and the next message answered on a new connection.
- One case for each bound of D4, at it and past it, and for each tool's errors.

In a cell: the `control` step as it is, with no change of its expectations.

## D6. Without the Python module

`rhizo chat` will start without a Python tool when there is none. The agent keeps its tools in one table, each with the JSON the model reads, and builds the list it sends from it. Leaving a tool out is then one argument and one sentence of the prompt, added by that change, not by this one.

## D7. Figures

Four GitHub machines (one EPYC 9V45, three 9V74), five rounds of each program in turn on the same machine (run 52850692867):

| | `chat.c` | Rust |
|---|---|---|
| The program in the control kernel | 838,192 bytes | 481,760 |
| `chat.static_bytes` | 1,052,096 | 557,896 |
| `chat.static_turn_us`, QEMU microvm | 127 to 135 µs | 125 to 138: -2 to +5 % |
| QEMU q35 | 106 to 133 | 126 to 140: +5 to +19 % |
| Firecracker | 104 to 129 | 115 to 136: +3 to +11 % |
| Cloud Hypervisor | 108 to 140 | 138 to 183: -1 to +48 %, on two levels in both programs |

The rounds' ranges touch everywhere but in one of the 16 cases. Still, 13 of the 16 are up: a turn of the Rust agent costs a few µs more. The system calls of one turn on Linux are the same but for memory: musl gives a page back when nothing in it is used and asks for it again at the next answer. Two such pairs of calls per turn came from building the list of tools anew for each request, and went. One pair per answer stays; doing without it would take an allocator of our own. That this is what the time goes to is likely and not measured.

No baseline goes up.
