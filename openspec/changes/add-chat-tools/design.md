# Design

## D1. A chat without tools (A)

- **The agent** is the same program, started as `chat URL MODEL no-tools`. Its requests carry no `tools`, and its system prompt says that it has none. The list of tools it offers is an argument of the conversation (D6 of `chat-agent-in-rust`), empty here: a call the model makes all the same is answered with `no tool named ...`, and one written into the text is text.
- **Its cell** has 32 MiB and may have no child: what the agent has for itself with a module beside it, without the module's half. It has no module policy, and `rhizo` loads no module for it.
- **Without Python.** A chat with no `--tools` first starts the kernel's CPython to load module `python`. When the kernel answers that it holds no such image, the chat says `no Python in this kernel: the agent has no tools` and goes on as with `--tools none`. Any other failure is still an error: a kernel with a Python that does not start is not one without.
- **`--agent python`** is the CPython agent with its own tools, so `--tools none` beside it is refused.
- **Leaving with `Ctrl-C`** ends `rhizo chat` and not its cell. The line that says the chat is ready now says so, with the `rhizo kill` that ends it. Whether it should end the cell is a change of its own.

Rejected: a second program for the agent without tools, since only its list and its prompt differ; and looking in the kernel for a Python before starting one, which would need a request that nothing else uses.

## Measured for B

Bun 1.5.0 in cells on x86_64, QEMU `microvm` emulated, one CPU, few runs, with a script of Bun in the agent's place. Memory holds elsewhere. Times do not: those on machines with KVM come before the third pull request of B.

| Memory of the VM | MiB |
|---|---|
| The image's files | 172 |
| Pages of Bun's program, one frame each for all cells | 173 |
| The warm Bun with our server | 57 |
| **Once per VM** | **402** |
| A chat's tools' cell, idle | 2 |
| The same after two snippets | 14 |

| Image | Download | Loaded | |
|---|---|---|---|
| `oven/bun:1.5.0-distroless` | 83.6 MiB | 169.7 MiB | glibc, the build our tests run |
| `oven/bun:1.5.0-slim` | 110.4 MiB | 240.0 MiB | one snippet ran |
| `oven/bun:1.5.0-alpine` | 78.2 MiB | 152.7 MiB | musl, one snippet ran |

## D2. Two cells (B)

- **The agent** is the program of A. It talks to the model.
- **The tools' cell** is a child of the agent, so it ends with it. It holds Bun, the files and the code the model writes. **It has no network**, no descendants and no handle but one end of a channel to the agent.
- **The tools** are `run_js`, `read_file`, `write_file` and `list_dir`. All four act in the tools' cell, so code and files see each other, and what the model leaves there is there at the next message.
- **The host makes the tools' cell**, not the agent through a module: after a fork only the host can place the copy, so with a module there would be two ways to do one thing. The agent has no module policy.

Rejected: one cell for agent and tools. Code the model writes would reach the model's server.

## D3. From the image to the cell (B)

1. `oven/bun:1.5.0-distroless` is pulled by a digest written in `rhizo`. Nothing is fetched without a yes, asked as `run --image` asks it. `rhizo web` asks nothing and prints the command to run first.
2. The image is loaded and published.
3. Bun starts in it with our server, one JavaScript file that `rhizo` gives. Where it prints `warm` it is frozen and published.
4. Each chat gets a copy of it under its agent, and a channel.

Steps 2 and 3 happen once per VM.

**Chats share memory.** Every tools' cell maps the same frames of Bun's program and, until it writes to them, of the warm Bun's memory, as cells do with the kernel's CPython. That is a choice against the rule of `add-images`, where an image stays private. It is made for this one image, by its digest, and never for an image that a user names: what is published is public bytes, and a Bun that has seen no conversation. Unpublished, each run of the image took 199 to 210 MiB of its own.

**Too little memory** is said before anything is fetched. The kernel sets a cell's limit aside whole, so a chat needs 402 MiB once, 160 for each branch (32 for the agent, 128 for its tools) and 128 more while it forks: 1,024 MiB hold two branches. The message gives the whole `rhizo up` line for it.

**What is slow says so.** Fetching, loading and starting Bun each print a line when they start, and the last one how long all took. No step reads the terminal but the question of step 1.

**The server removes Bun's own file** from its view before it is frozen. Nothing reads it again: the program is mapped. With the file, each suspend and resume left the cell 171 MiB larger, since a snapshot holds a cell's files; without it, 18 MiB.

## D4. `/fork`, `/suspend` (B)

A fork makes each branch in this order, between two turns of the conversation: the cells are not copied at one instant, so a fork while the agent answers is refused, saying why.

1. Fork the agent.
2. Raise the first agent's limits by one tools' cell. A copy of the tools' cell starts beside it, under the same parent.
3. Fork the tools' cell.
4. Move the copy under the new agent.
5. Set the first agent's limits back.
6. Give both copies a new channel, under a label not used before.

The agent goes first because a copy takes its limits. Both copies find the old channel ended and open the new one. Tried: variables and files went on in both branches, each with its own.

**A step refused** ends what the fork made, sets the limits back, and says why. The first conversation is as it was.

**`rhizo` killed between two steps** leaves no cell without an owner beyond an agent copy, which `rhizo ps` lists like any branch today. What else is left ends with an agent:

| Killed after | Left |
|---|---|
| 1 | a branch without tools |
| 2 | that, and the first agent's limits raised |
| 3 | that, and a second tools' cell under the first agent |
| 4 | the new branch with its tools and no channel, the limits raised |
| 5 | the same, limits as before |

`rhizo chat --cell` and `rhizo web`, before they use an agent, **settle** it: its limits set as a new chat's, each tools' cell under it that shares no channel with it ended, and one made if none is left. The first conversation goes on with its own. A branch left without a channel starts with new tools, and its model is told.

**One at a time.** Who settles an agent, forks it or replaces its tools' cell holds a lock, a file in the state directory (`tools/lock`), so none ends what another is making. Making the warm Bun has a lock of its own: a chat that waits for it then finds it.

**Channels.** A cell's entry for a channel stays after the channel's end, counts as one of its sockets, and is copied with it. Both programs remove the entries of older channels when they take a newer one. The newest stays, so that its label is not given again; a label already taken makes the host try the next. The host does not see the channels of a copy that plain `rhizo fork` made and counts from 1 again there, so an agent takes any number but the last it used for a new channel. A new tools' cell gets one CPU whatever the first one had: the kernel's list does not say how many that was.

**`/suspend`** and resume act on the agent's subtree. Both cells came back and answered, with variables and files kept.

## D5. A snippet that does not end (B)

| After | What is done | What is left |
|---|---|---|
| 10 s | `node:vm` stops the script | all of it |
| 11 s | the thread that runs snippets is ended and started again | the files; variables are lost |
| 20 s | the cell is ended and a new one made | nothing |

Tried in a cell: the first stops `while (true) {}`, and the second an endless `await` loop. `Bun.sleepSync` is the one call found that only the third stops, so snippets do not have it.

**The clocks.** The first two are the server's, inside the tools' cell, and hold for code that does not attack it. The third is the agent's, in its own cell: it stops waiting, tells the model, and tells `rhizo`, which ends the cell. With no `rhizo` attached the cell stays, within its limit of CPU, until one settles the agent (D4). The line that tells `rhizo` comes from a cell, which can print it without end: `rhizo chat` and `rhizo web` make at most 4 new cells for one message, then say so and make no other before the next. The model is told each time which of the three happened.

## D6. The tools' cell is hostile (B)

`node:vm` is no wall. A snippet is taken to own the tools' cell, the server in it and the channel. So the agent treats what comes from there as it does what comes from the network:

- a message is at most 64 KiB, and one that is not the JSON expected is dropped;
- each call has a number, and an answer to any other is dropped, whether early, late or a second one; after 64 dropped in one call the cell is taken as lost;
- a result is cut: 4,000 characters of output, half from each end, 16,000 of a file;
- control characters are written out before a terminal sees them.

The time of a call counts from the call, so what the cell sends meanwhile does not lengthen it. A call takes 30 s in all at most, with the 10 s it may wait for a new channel.

A snippet can still answer its own call, or one to come, with a lie. It was the model's own code.

## D7. What a copy repeats (B)

Copies of one warm Bun would draw the same numbers. In Bun 1.5.0, `crypto.randomUUID`, small `crypto.getRandomValues`, `crypto.randomInt` and `Math.random` repeated between two copies. The first three draw from a store that Bun fills ahead.

So when `/run/rhizo/generation` changes, the server empties those stores before it answers, which took 2 to 27 ms emulated, and `Math.random` draws from the system's generator instead of Bun's. After that these, `Bun.randomUUIDv7`, `randomBytes` and a large `crypto.getRandomValues` differed between two copies and between two branches of a fork. The size of the stores is Bun's own matter, so the test asks for the values, and a new version of Bun must pass it.

## D8. The language, the files and the limits (B)

- `Bun.Transpiler` with `replMode` gives TypeScript, `await` at the top, `const` declared again and the value of the last expression, which is waited for if it is a promise. `import` works through an option of `node:vm`.
- `write_file` takes `append`. A call that does not fit one message is refused with the bound, and the text to write in parts with `append`.
- `--tools-memory` (128 MiB) and `--tools-cpus` (1) are set on the tools' cell itself.

## D9. Times on machines with KVM (B)

QEMU `microvm`, 1 CPU, 1 GiB, `rhizo` built by `cargo build`, a fake model that answers at once. Medians of 6 machines with 5 VMs each (run 52916410469, commit c21f1f4). Snippets are without the model's time.

| | Xeon 6975P-C | EPYC 9V74 | EPYC 9V45 | All |
|---|---|---|---|---|
| First chat, with the download (84 MiB) | 11.6 s | 20.8 s | 14.4 s | 11.3–22.7 s |
| First chat of a VM, the image on disk | 8.5 s | 15.1 s | 9.0 s | 8.4–17.1 s |
| Next chat, ready | 8.7 ms | 9.7 ms | 8.0 ms | 7.3–11.6 ms, one 533 ms |
| Its first snippet | 22.9 ms | 21.0 ms | 21.0 ms | 18.9–24.7 ms |
| A later snippet | 0.59 ms | 0.48 ms | 0.47 ms | 0.38–3.6 ms |
| `/fork 1` | 3.0 ms | 3.3 ms | 3.3 ms | 2.6–3.9 ms |
| `/suspend` | 9.5 ms | 5.2 ms | 5.4 ms | 3.4–11.8 ms |
| Resume | 6.6 ms | 3.0 ms | 3.1 ms | 2.7–8.8 ms |

The chat of 533 ms is one of 90, the second of the fifth VM of an EPYC 9V74. Its console was not kept and its cause is not known.

**The first chat waited for the host.** `rhizo` checks an image's layers by SHA-256 and unpacks their gzip, and `cargo build` left both unoptimized. The time until the warm Bun is ready, the image on disk, with those crates optimized (medians of 3, all on one machine in turns; run 52918240850):

| Optimized | Xeon 6975P-C | EPYC 9V74 |
|---|---|---|
| nothing | 8.4 s | 13.2 s |
| gzip | 6.6 s | 10.6 s |
| SHA-256 | 3.6 s | 4.3 s |
| both | 1.7 s | 1.7 s |
| every dependency | 1.7 s | 1.7 s |

So `Cargo.toml` optimizes both in `dev`: SHA-256 took about 4.8 s of the 8.4 and gzip about 1.9. A clean `cargo build -p rhizo-cli` takes as long as before, 32 to 36 s against 33 to 39 s, the unoptimized one first each time. With every dependency optimized it takes 64 to 66 s for no more speed.

## D10. The same with Python (C)

`--tools python` gives the agent the cells, the channel, the fork and the limits of D2 to D6, with a Python image in place of Bun's. The server is one Python file, `cells/python/tools.py`, and the agent offers `run_python` where it offered `run_js`. The other three tools have the same words and bounds.

**The image** is `gcr.io/distroless/python3-debian13`, by its digest. Measured with a trial server on x86_64, QEMU `microvm` emulated, one run each. Memory holds elsewhere, times do not:

| Image | Python | Download | Loaded | Free memory gone once per VM |
|---|---|---|---|---|
| `python:3.13-alpine` | 3.13, musl | 16.2 MiB | 49.5 MiB | 88 MiB |
| `distroless/python3-debian13` | 3.13.5, glibc | 21.5 MiB | 62.2 MiB | 108 MiB |
| `python:3.13-slim` | 3.13, glibc | 41.1 MiB | 124.2 MiB | 170 MiB |

A copy takes under 0.1 MiB idle, and 6 to 13 MiB after a few snippets with imports. Distroless has no shell and no `pip`, neither of which works in a cell with one program and no network. Alpine saves 20 MiB once, with another C library than the CPython our tests run: it is the second choice if Distroless takes its digest away.

**A cell gets 128 MiB**, as with Bun, and `--tools-memory` sets it. The 32 MiB of the module of the kernel's CPython is too near what a snippet with imports takes.

**What stays.** With no `--tools`, a kernel with CPython gives its module as today. This one needs neither `RHIZO_CPYTHON_SRC` nor a compiler.

## D11. What the server does before it is frozen (C)

1. **It imports** the modules that snippets use most and every extension module of the image. These images carry no compiled `.pyc`: importing `sqlite3` and `urllib.request` in a snippet took 8 s emulated, and nothing when the server had done it. It costs 17 MiB once per VM: 141 in place of 124 (D15).
2. **It removes files** from its view that are not read again: Python's program and the shared libraries, which are mapped, and documentation. The standard library, the time zones and `/etc` stay. A snapshot holds a cell's files, so a suspend and resume left a cell with 68 MiB more, and with this about 20 MiB.
3. It runs `1 + 1`, prints `warm`, and reads the channel.

So a snippet cannot start another Python with `subprocess`; it would have found no shell either. The description of the tool says that there are no other programs.

**Snippets run in one namespace**, so variables stay. The value of a last expression is shown, as today. `print`, `sys.stdout` and `sys.stderr` give the output, cut to its first and last 2,000 characters. `input()` finds the end of the file.

A small model often ends a snippet with `return`, which Python refuses outside a function. The server takes it as Bun's does: it shows the value and ends the snippet, by an exception in its place, so names stay where they are. An `except:` without a name around it catches that exception, and the snippet goes on after the value is shown.

## D12. A snippet that does not end, in Python (C)

| After | What is done | What is left |
|---|---|---|
| 10 s | a timer's signal raises an exception in the snippet | all of it |
| 20 s | the cell is ended and a new one made | nothing |

The exception is no `Exception`, so `except Exception` does not catch it, and the timer goes on every 0.25 s, for a snippet that catches it once and goes on. Tried on Linux, with a limit of 1 s:

| Snippet | Stopped by the timer |
|---|---|
| `while True: pass`, the same in a `try` with `except Exception`, `time.sleep(30)` | yes |
| `10 ** 10 ** 9`, a regular expression that backtracks without end | yes |
| `except BaseException` around a loop, once | yes, at the second signal |
| the same inside another loop | only if a signal falls between two rounds |
| one that turns the timer off | no |
| `sum(itertools.repeat(1))`: one call into C that looks at no signal | no |

Those that go on reach 20 s and lose variables and files. There is no middle step as with Bun: Python cannot end a thread. Rejected: snippets in a second process, ended by the first. That keeps files, but it costs each chat a second Python and the server a way to pass state, for a case that today loses the module's state too.

## D13. What a copy repeats, in Python (C)

- **`random`** is seeded once, so copies would draw the same. When `/run/rhizo/generation` changes the server seeds it again. A `random.Random` that a snippet made itself goes on in both branches of a fork, as its other variables do.
- **`secrets`, `uuid.uuid4`, `os.urandom` and `tempfile`** ask the kernel each time and differed between two copies.
- **`ssl.RAND_bytes`** differed between two copies of a server that had not used it. Two branches after a snippet that used it have not been tried: the test does, and the server mixes new bytes in if they repeat.
- **`hash("a")` is the same in all copies**, as Python draws its key once at the start. The key guards a server against chosen keys in its dictionaries; here all input is the model's own.

## D14. Two languages in one VM (C)

- **Each has its own template**, made when first asked for. Its name holds a sum of the server and the image, so they do not mix. A chat has one language.
- **`rhizo` must know an agent's language** to give it new tools when it settles an agent whose cell is gone. The label of the agent's cell says it, `chat-bun` or `chat-python`, and no label is Bun's, as agents of today have none.
- **In the code**, what is Bun's in `cli/src/chat/tools.rs` becomes one record per language: image, size of the download, server, program, environment, what it takes once, the label and the words shown. The functions of D3 to D5 take it. `Agent::Bun` becomes `Agent::Apart` with a language, and the agent program takes `python` beside `bun`.

## D15. Times and memory on machines with KVM (C)

QEMU `microvm`, 1 CPU, 1 GiB, `rhizo` built by `cargo build`, a fake model that answers at once. 4 machines with 5 VMs each (run 52968442778, commit 425d1fb). Medians, and the range of all. Snippets are without the model's time.

| | EPYC 9V45 (2) | EPYC 9V74 (2) | All |
|---|---|---|---|
| First chat, with the download (21.5 MiB) | 11.6, 17.1 s | 14.6, 22.2 s | 11.6–22.2 s |
| First chat of a VM, the image on disk | 0.84, 0.85 s | 1.02, 1.05 s | 0.81–1.09 s |
| Next chat, ready | 3.9, 4.0 ms | 4.3, 4.7 ms | 3.6–9.3 ms |
| Its first snippet | 19.0 ms | 18.9 ms | 13.6–19.6 ms |
| A later snippet | 0.44, 0.48 ms | 0.49, 0.63 ms | 0.39–0.79 ms |
| `/fork 1` | 2.4, 2.8 ms | 2.6, 2.8 ms | 2.4–8.9 ms |
| `/suspend` | 3.2, 3.3 ms | 3.3, 3.5 ms | 3.1–3.6 ms |
| Resume | 3.1 ms | 2.8, 3.1 ms | 2.8–3.3 ms |

**The first download is slow for its size.** The image has 48 layers, and `rhizo` fetches them one after another. Bun's 84 MiB, in few layers, took 3 to 6 s more than the image on disk (D9), these 21.5 MiB 11 to 21 s. Fetching some at once is left for a change of its own.

**Memory gone once per VM**, on all four machines the same, after a first chat that ended:

| The server imports | Free memory gone | Ready after |
|---|---|---|
| the modules of D11 | 140.5 MiB | 0.83–1.04 s |
| nothing beside its own | 123.5 MiB | 0.57–0.75 s |

`rhizo` asks for 141 MiB before it fetches. The 133 and 108 MiB measured before were of a trial server, emulated. Without the imports, the server also removes modules that snippets then lack, `sqlite3` among them, so that row would need another rule for what stays.

A conversation suspended after a few snippets is a snapshot of 71.6 MiB.

## D16. A copy looks for its channel often at first (C)

A copy of the server starts before the host gives it its channel, finds none and waits to look again. That wait was 20 ms, and nearly all of a chat's first snippet. No event tells of a new channel: the kernel has no `inotify`, and a cell's inbox announces only channels that the other cell opens itself.

So the server looks 1 ms apart for the first 50 looks after a copy, which it knows by `/run/rhizo/generation`, and 20 ms apart after that. The first snippet with each pause, in Python, medians of 18 chats (run 52980538794):

| Pause | EPYC 9V74 | EPYC 9V45 | Xeon 8573C | Xeon 8370C |
|---|---|---|---|---|
| 20 ms | 18.8 ms | 18.9 ms | 18.9 ms | 19.3 ms |
| 5 ms | 3.8 ms | 3.8 ms | 3.8 ms | 4.4 ms |
| 1 ms | 1.6 ms | 1.5 ms | 2.4 ms | 2.5 ms |
| 0.2 ms | 1.5 ms | 1.4 ms | 2.4 ms | 2.6 ms |

Before and after, medians of 18 (run 52983069367, commit 9efe4e1; 5b6713f before):

| First snippet | EPYC 7763 (3) | Xeon 8573C |
|---|---|---|
| Python, before | 18.2, 18.4, 18.4 ms | 18.8 ms |
| Python, after | 1.7, 1.7, 1.8 ms | 2.3 ms |
| Bun, before | 20.6, 20.7, 20.8 ms | 22.3 ms |
| Bun, after | 1.7, 1.7, 1.7 ms | 2.2 ms |

Later snippets take 0.3 to 0.5 ms before and after.

**What a copy without a channel costs.** Its looks 20 ms apart, fewer than 50 a second, take 1.2 to 3.4 ms of CPU a second in Python and 2.1 to 3.2 in Bun (medians on four machines, run 52983846973). So the 50 quick looks take about as much once: some 2 to 4 ms of CPU (derived, not measured), in the first tenth of a second, and nothing more than before after that. In Python a look takes up to 1.8 times as long as before, as it reads the generation too.

**`rhizo` leaves no copy without one.** The same command that makes a copy gives it its channel, for a new chat, `/fork`, the ideas and the copies for Stop of `rhizo web`. From then on the copy waits in `read` and looks at nothing, however long nobody uses it. Only a copy whose `rhizo` was killed between the two steps goes on looking, until the agent is settled (D4).
