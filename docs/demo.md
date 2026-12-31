# Demo: an agent in a cell, with your own model

`rhizo` is Rhizo's control-plane tool: `rhizo up` boots a Rhizo VM whose
kernel serves requests, and the other commands run, list, suspend, resume,
fork and kill its cells. The kernel only executes; what to run and when to
suspend or fork is decided by `rhizo` on the host.

`rhizo run python-agent` runs a real agent in a cell: CPython 3.13 with
`cells/python/agent_loop.py`, talking over HTTP to a model you run on your
machine through any OpenAI-compatible `/v1/chat/completions` API with tool
calls (Ollama, llama.cpp's `llama-server`). It runs three turns (the model
asks for a tool, the cell runs it: a computation and a file written and
read back), with `rhizo` suspending and resuming the cell after every turn
while its connection to the model stays open; then, at the agent's
decision point, `rhizo` forks it into three branches that each explore a
different tool result over a connection of their own.

Every step is printed as it happens, with its time split between the model
and Rhizo:

```text
$ rhizo up
rhizo is up: qemu-microvm (x86_64), 256 MiB, 1 CPU, kernel answering 90 ms after launch; control round trip 1577 us; state in /home/me/.rhizo
$ rhizo run python-agent --llm http://127.0.0.1:11434 --model qwen2.5:1.5b
[rhizo] cell 1: CPython with `agent_loop.py`, model `qwen2.5:1.5b` at http://127.0.0.1:11434; started in 22.8 ms (round trip 36.0 ms)
[agent] user: Explore the sums and keep notes.
[turn 1] model (8.5 ms): I think the sums look fine.
[turn 1] no tool call: asked again (python 5.7 ms)
[rhizo] suspended between turns (15431 KiB snapshot, connection parked) in 24.8 ms (round trip 32.8 ms), resumed in 3235 us (round trip 10.2 ms)
[turn 2] model (11.6 ms): calls compute(n=2100, seed=3)
[turn 2] tool: value=9450, 1 notes (python and tool 56.6 ms)
...
[agent] decision point: asking for a fork
[rhizo] forked the agent at its decision point into 3 branches (cells [5, 6, 7], copy-on-write, own connections) in 8454 us (round trip 17.3 ms)
[branch 1] running
[branch 2] explores variant 2 of the last result: value=6968
[rhizo] all 3 branches running 106.8 ms after the fork request
...
[branch 0 turn] tool: value=10800, 4 notes (python and tool 3.4 ms)
rhizo-demo done in 1238 ms: 3 suspend and resume (median 28.0 ms), fork into 3 branches 8454 us (kernel times)
$ rhizo ps
ID     STATE                  IMAGE
1      killed                 cpython
5      exited 0               cpython
6      exited 0               cpython
7      exited 0               cpython
(4 cells, listed in 187 us (round trip 975 us))
$ rhizo down
```

(Under emulation, against a stand-in model that answers at once.)

`[agent]`, `[turn N]` and `[branch N]` lines come from the agent in the
cell (model time: request sent until the whole answer is read; Python time:
the rest of the turn). `[rhizo]` lines come from `rhizo`: the first time is
the kernel's own for the operation, the round trip is what the host saw.
Model answers are shown whole, on one line.

`cargo xtask demo agent --llm URL --model NAME [--vmm V]` does the same in
one command: it builds the control kernel and `rhizo`, then runs `rhizo up`,
`rhizo run python-agent` and `rhizo down`.

This is a demo: CI runs the same agent through `rhizo` against a
deterministic fake model instead (`cargo xtask test --only control`, and the
`workload.agent_*` and `control.*` metrics in `bench/README.md`), so no
model is downloaded there.

## What you need

- Everything in the README's "Try it" section, plus `zlib1g-dev`.
- CPython's pinned source, built into the cell on first use (a few
  minutes, then cached under `target/cpython`). It is built natively, so
  the kernel's architecture is the host's (`rhizo up` picks it).

```bash
curl -LO https://www.python.org/ftp/python/3.13.18/Python-3.13.18.tar.xz
export RHIZO_CPYTHON_SRC=$PWD/Python-3.13.18.tar.xz
```

- `rhizo` itself, from the checkout:

```bash
cargo build -p rhizo-cli
export PATH=$PWD/target/debug:$PATH
```

- A model that can call tools. Small ones work: Qwen2.5 1.5B Instruct,
  Llama 3.2 3B Instruct. When a model answers without calling the tool
  (small ones often do), the turn still completes: its reply is shown and
  the agent asks again.

## With Ollama

```bash
ollama serve &
ollama pull qwen2.5:1.5b
rhizo up
rhizo run python-agent --llm http://127.0.0.1:11434 --model qwen2.5:1.5b
rhizo down
```

## With llama.cpp

`--jinja` makes `llama-server` apply the model's chat template, which is
what turns its output into tool calls:

```bash
llama-server -m qwen2.5-1.5b-instruct-q4_k_m.gguf --jinja --port 8080 &
rhizo up
rhizo run python-agent --llm http://127.0.0.1:8080 --model qwen2.5
rhizo down
```

(`llama-server` serves the one model it loaded, whatever `--model` says.)

## Talk to an agent

`rhizo chat` puts you in a conversation with an agent running in a cell:
by default the static agent `cells/chat` (a Rust program of about
470 KiB), with `--agent python` CPython with `cells/python/agent_chat.py`;
both hold the same conversation. The agent keeps the whole conversation
in the cell and gives the model four tools that run inside it: a Python
snippet (its output capped at 4000 characters, stopped after
10 s; as in the Python REPL, a last line that is an expression shows its
value), read a file, write a file, list a directory. A call the model
writes into its text instead of making it (`{"name": "run_python",
"arguments": {...}}`, as small Qwen models sometimes do) runs as a call.
Type a message, read
the answer as the model writes it, type the next; after each answer `rhizo`
prints the turn's time, the model's apart from Rhizo's. When the model thinks
before it answers, the chat says `[thinking]`, and `rhizo web` shows a line
"Thinking" that opens: what is in it may be wrong, and it is not the answer.

```text
$ rhizo up
$ rhizo chat --llm http://127.0.0.1:11434 --model qwen2.5:1.5b
[rhizo] loaded module python 3.13 (unsigned) as template 1, for the agent's snippets
[rhizo] chat cell 2: the static agent, model `qwen2.5:1.5b` at http://127.0.0.1:11434; started in 3481 us (round trip 10.4 ms)
[rhizo] ready 586.2 ms after the request; type a message, /help for commands; Ctrl-C leaves the cell running (`rhizo kill 2` ends it)
[1]> How many primes are there below 10000?
  [tool] run_python
      print(sum(all(n % d for d in range(2, int(n**0.5) + 1)) for n in range(2, 10000)))
  [tool] ->
      1229
There are 1229 primes below 10000.
[rhizo] model 2950.4 ms, rhizo 61.2 ms (agent in the cell 52.0 ms, delivery 9208 us)
[1]> /fork 2
[rhizo] forked cell 1 into [2, 3] (copy-on-write, the conversation shared) in 3949 us (round trip 6207 us); still on 1
[1]> /switch 3
[rhizo] now talking to cell 3
[3]> Write them to /primes.txt instead.
...
[3]> /suspend
[rhizo] suspended cell 3 (17208 KiB snapshot) in 531.7 ms (round trip 538.2 ms); `rhizo chat 3` resumes it
$ rhizo chat 3
[rhizo] talking to cell 3, resumed in 15.3 ms (round trip 16.4 ms); /help for commands
[3]>
```

(An illustration under emulation: Rhizo's times are of the order the
`control` test step measures against the fake model, the model's depends
on yours. The benchmark's figure for a turn is `chat.turn_us`, see
`bench/README.md`.)

With Ollama or llama.cpp, as for the scripted demo (any model that calls
tools; small ones sometimes answer without calling them, which is fine):

```bash
ollama serve & ollama pull qwen2.5:1.5b
rhizo up
rhizo chat --llm http://127.0.0.1:11434 --model qwen2.5:1.5b

llama-server -m qwen2.5-1.5b-instruct-q4_k_m.gguf --jinja --port 8080 &
rhizo chat --llm http://127.0.0.1:8080 --model qwen2.5
```

To talk to a model without giving it any tool, add `--tools none`. This
needs no CPython in the kernel, so nothing is built but Rhizo itself; it is
also what a chat gets, and says, when the kernel holds no Python:

```bash
rhizo chat --llm http://127.0.0.1:11434 --model qwen2.5:1.5b --tools none
rhizo web --llm http://127.0.0.1:11434 --model qwen2.5:1.5b --tools none
```

With `--tools bun` the model runs JavaScript and TypeScript, with files, and
again nothing is built but Rhizo itself. Bun runs in a cell of its own beside
the agent's, with no network:

```bash
rhizo up --memory 1024
rhizo chat --llm http://127.0.0.1:11434 --model qwen2.5:7b --tools bun
```

The first time, `rhizo` asks whether it may fetch Bun's image (84 MiB) and
starts it, which takes 402 MiB of the VM once; it says what it is doing. The
next chats in that VM share it and take 160 MiB each, and a fork 128 more
while it runs. `rhizo web` takes the same options, and asks before it serves
the page. Variables and files last from one message to the
next, and a branch of `/fork` has its own. `--tools-memory` and
`--tools-cpus` size the tools' cell.

`--tools python` is the same with Python 3.13 and its standard library, from an
image of 22 MiB that takes 141 MiB of the VM once:

```bash
rhizo chat --llm http://127.0.0.1:11434 --model qwen2.5:7b --tools python
```

For one message the agent asks the model 30 times at most, the last time for
an answer with what there is. `--steps N`, from 4 to 200, sets another limit.

Inside a chat:

| Type | What happens |
|---|---|
| a message | It goes to the agent's standard input; its answer is shown as it comes, each tool call with its result, then the time split. A message typed while a turn runs waits for it (`[rhizo] queued for the next turn`) |
| `/fork K` | Forks the conversation into `K` new cells sharing its memory and history copy-on-write; you stay on the current one |
| `/branches` | The branches this session knows (the first cell and those it forked or switched to), with their states |
| `/switch N` | Talk to cell `N` from now on (resumed first if suspended) |
| `/suspend` | Suspends the current branch and leaves; `rhizo chat N` resumes it later, history and files included |
| `/exit` | Ends the current branch and leaves (other branches keep running: `rhizo ps`, `rhizo kill N`) |
| `/help` | The commands |
| Ctrl-D | Closes the agent's input: the branch ends for good (use `/suspend` to leave it for later), and the chat with it |

`model` is the time the agent waited for the model's answers (requests
sent until answers read); `rhizo` is everything else from Enter to the
answer's last line: the agent's own work in the cell (JSON, tools,
printing) and the delivery both ways (the kernel and the control channel).

How it works: a cell started for a chat reads its standard input from a
pipe whose write end the host holds; each line is a control request
(`input`), and Ctrl-D closes the host's end (`close-input`). The pipe is
part of the cell, so a suspended branch keeps unread input, and each fork
gets its own copy; `rhizo` decides which branch you are talking to. With
standard input from a file or a pipe, `rhizo chat` echoes each line
(`> ...`) instead of prompting, so a conversation can be scripted: CI does
exactly that against the fake model (`cargo xtask test --only control`).

Limits: one conversation on screen; with `--agent python` answers appear
whole, not word by word; an answer that is cut half way stays on screen, and
the model does not remember it; a turn cannot be interrupted (a snippet stops
by itself after 10 s, but a single long call into C runs to its end); a new
`rhizo chat N` knows only cell `N` until you fork or switch.

The static agent runs its snippets in module `python`
([modules](cell-hierarchy.md#modules-capabilities-as-child-cells)): `rhizo chat` loads the kernel's CPython,
warmed up and frozen, as that module when none is loaded, and the agent
adds it as a child cell at its first snippet; a conversation that never
runs one never starts Python. The CPython agent's cell has `/app` (the
agent), `/usr/lib/python3.13` (the standard library) and an empty `/tmp`
for scratch files; files a tool
writes stay in the cell, and travel with it through `/fork` and
`/suspend`. Small models (1.5B) often answer without calling a tool,
sometimes with an invented result or an empty answer (shown as
`(no answer)`): that is the model, not the cell. Asking explicitly ("use
`run_python` to…") or a larger model (Qwen2.5 7B, Llama 3.1 8B) helps.

## Compare what your model is told

`cargo xtask questions` asks your model 30 tasks with sums, texts, files and
data, each in a new chat with `--tools bun`, and checks the answers by a
program. With two texts of instructions it says whether one is better. Try the
command and the model first with each task once, which compares nothing:

```bash
cargo xtask questions --llm http://127.0.0.1:11434 --model gpt-oss:20b --rounds 1
```

It fetches Bun's image without asking (84 MiB), and says how long all will
take, first by a guess and then by the tasks done. At a minute each this is
half an hour. A comparison asks each task three times with each text, some
three hours, so leave it for the night:

```bash
cargo xtask questions --llm http://127.0.0.1:11434 --model gpt-oss:20b \
  --words xtask/questions/words/before.txt --words own
```

`own` is what the agent says by itself; an empty file (`none.txt`, beside the
other) is no instructions. `--tools bun --tools python` compares the two
languages instead, with the same text. Stop it when you want: the same command goes on
after the last conversation that ended. At the end come the tables, for each
side the right answers, times, tokens, requests, repeated calls and failures.
Conversations that were not right are kept whole, in files on your machine
only, and the last lines say where. `--only 5,12` asks some tasks alone.

## Driving cells by hand

`rhizo up` builds the control kernel on first use (or takes `--kernel`) and
leaves a small background server that owns the VM; its state (the control
socket, the kernel's console in `console.log`) is in `~/.rhizo`, or
`--state DIR`, or `$RHIZO_STATE`; `rhizo down` leaves only `console.log`
there, the last VM's console. Unchanged, `rhizo up` reuses the kernel it
built. Then:

```bash
rhizo run hello                       # a program the kernel holds, to its end
rhizo run idle --detach               # prints `cell N started`
rhizo suspend N                       # snapshot kept in the kernel
rhizo resume N                        # same identifier
rhizo fork N 3                        # three copy-on-write children
rhizo attach N                        # its output until it ends
rhizo kill N                          # a second kill forgets it
rhizo run python --file /app/x.py='print(6*7)' -- /app/x.py
rhizo ps
rhizo stats                           # memory, and what each cell uses
```

Every command prints the kernel's time and the round trip.

An agent saved to a file and loaded after `rhizo down` and `rhizo up` has its
model again on the same computer, once you let it: a file holds no permission.

```console
$ rhizo load agent.snap --egress model --llm gate
```

## Which VMM, and where the guest finds the model

`rhizo up --vmm` picks the virtual machine (default: QEMU `microvm` on
x86_64, QEMU `virt` on AArch64); `--memory`, `--cpus` and `--accel` set the
rest. Give `--llm` as the host sees the model. An agent that `rhizo chat`,
`rhizo web` or `run python-agent` starts reaches it through the model gate, a
process of the host that `rhizo up` holds, so `127.0.0.1` is enough on every
VMM. A cell of your own (`run --egress model --llm URL`) reaches the model
itself, and there `rhizo` rewrites a loopback address to the host's address as
the guest sees it:

| VMM | Guest network | The host, seen from the guest | The model must listen on |
|---|---|---|---|
| `qemu-microvm`, `qemu-q35`, `qemu-virt` | QEMU user network (DHCP) | `10.0.2.2` | `127.0.0.1` is enough |
| `firecracker` | tap device `rhizotap0` | `172.16.0.1` | `172.16.0.1` or `0.0.0.0` |
| `cloud-hypervisor` | tap device `rhizotap1` | `172.16.1.1` | `172.16.1.1` or `0.0.0.0` |

For such a cell on Firecracker or Cloud Hypervisor, make the model listen beyond the
loopback: `OLLAMA_HOST=0.0.0.0 ollama serve`, or `llama-server --host
0.0.0.0`. Both need KVM, and the tap devices need password-less `sudo`
(`rhizo up` creates them). Another IPv4 address in `--llm` is passed as it
is: QEMU's user network reaches other machines; the tap devices have no
route beyond the host.

QEMU uses KVM when `/dev/kvm` is usable; `--accel tcg` forces emulation.

## What to expect

The model's time dominates every turn: from a few hundred milliseconds to
several seconds per answer for a 1.5B model on a CPU, more for longer
conversations. Rhizo's own steps, measured by the kernel:

| Step | With KVM (CI's figures, fake model) | Under emulation (TCG) |
|---|---|---|
| Python and tool, per turn | about 0.1 ms | 5 to 100 ms |
| Suspend (15 MiB snapshot) plus resume | about 2.7 ms (eager resume) | 25 to 55 ms (lazy resume) |
| Fork into 3 branches | about 1.2 ms | 10 to 80 ms |
| A request's round trip from the host | `control.roundtrip_us` | 0.3 to 3 ms |

Under emulation everything in the guest is 10 to 100 times slower, but the
model runs natively on the host, so the demo stays usable.

## Caveats

- **Plain HTTP only.** The cell's CPython has no TLS yet (design D2 of
  `add-agent-workload`), so hosted APIs over HTTPS are out of reach; run
  the model locally, or put a plain-HTTP proxy next to it.
- **IPv4 addresses**, not host names, in `--llm`.
- **The guest polls.** Its network card and its control channel are
  polled: a turn's model time includes up to one polling period, and an
  idle control kernel wakes every 2 ms (design D4 of `add-control-plane`).
- **The control channel is the VM's vsock** where it has one (always on
  Firecracker and Cloud Hypervisor, on QEMU when the host's vhost-vsock
  device is usable) and the serial line otherwise, which is fine for
  requests and output but slow for bulk data (change `control-over-vsock`).
  A vsock connection is served only once it presents the secret the kernel
  drew at boot and printed on its serial line, which `rhizo up` keeps in
  memory and out of `console.log` (change `authenticate-control-channel`).
- **Snapshots stay in the VM's memory**; `rhizo down` drops them.
- **Memory.** `rhizo up` gives the guest 256 MiB: the agent and its three
  branches fit easily (they share their pages copy-on-write).
- **Linux hosts only.**
