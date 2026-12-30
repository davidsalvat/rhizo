# Design

## D1. The standard library, with musl

D6 of `add-cell-modules` rejected Rust because it weighed `no_std` only. A probe (30 December 2026) ran one small program with the standard library in a cell, on the ordinary control kernel: directories, files, sockets, standard input and its errors. It needed nothing that the kernel lacks.

| Static program, x86_64 | Bytes |
|---|---|
| `chat.c`, glibc | 838,192 |
| The probe, Rust with glibc | 1,384,400 |
| The probe, Rust with musl | 430,112 |
| An empty Rust program, musl | 372,768 |

- **musl** (MIT) comes with the Rust target `x86_64-unknown-linux-musl`, which `rustup` installs from `rust-toolchain.toml`. Linked with `rust-lld`, it needs no C compiler.
- **What it costs:** one more target to download. A `no_std` agent would be smaller still, but it would bring back system calls, memory and formatting of our own, with their `unsafe`.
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
- **Error texts.** Eight errors read otherwise in musl than in glibc and Python (`EIO`, `ENOMEM`, `EMFILE`, `ENAMETOOLONG`, `ELOOP`, `ENETUNREACH`, `ETIMEDOUT`, `EHOSTUNREACH`), and the standard library adds `(os error N)`. The agent writes them as today, from a table of those eight.
- **A copy** finds its connections reset, and opens the one to the model and adds the module again, as today.
- **Before the C goes**, both programs run on Linux against the same scripted model, with answers that reach every branch, and their requests and output are compared byte for byte. That comparison is made once, in this change's pull request; what stays is the transcript and the tests of D5.

## D4. Bounds

`chat.c` has one, the depth of nesting (64), and ends when a conversation passes 4,096 messages. The agent's cell has 64 MiB. New ones:

| What | Most |
|---|---|
| The status line and headers of an answer, and the lines between its chunks | 64 KiB |
| The body of an answer | 4 MiB |
| JSON values in one answer | 65,536 |
| Conversation sent to the model | 16 MiB |

- A `Content-Length` or a chunk's size that is no number is an error; `chat.c` reads it as 0.
- Past a bound, the turn ends with `[agent] the model failed: ...` and is taken out of the conversation, as any failure of the model today.
- **A call written in the text** is looked for at each `{`, each time up to the end of the text, so 4 MiB of braces and an open string would keep the CPU for hours. The search stops once it has read 16 MiB in all.

## D5. Tests

On the host, for both readers:

- **Any bytes, and valid answers damaged** (cut short, bytes changed, sizes changed, nested deeper): a value or an error, never a panic. Sizes stay within D4.
- **Any value** written and read again is the same.
- **HTTP split anywhere** between reads gives the same answer as whole, sent with a length or in chunks.
- One case for each bound of D4, at it and past it, and for each tool's errors.

In a cell: the `control` step as it is, with no change of its expectations.

## D6. Without the Python module

`rhizo chat` will start without a Python tool when there is none. The agent keeps its tools in one table, each with the JSON the model reads, and builds the list it sends from it. Leaving a tool out is then one argument and one sentence of the prompt, added by that change, not by this one.

## D7. Figures

| | Before | Expected |
|---|---|---|
| The program in the control kernel | 838,192 bytes | about 450,000 |
| `chat.static_bytes` | 1,052,032 | less, by about as much |
| `chat.static_turn_us` | baseline 124 to 168 µs | level; measured before and after on the same machines |

No baseline goes up.
