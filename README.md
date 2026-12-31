<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo/rhizo-logo-dark.svg">
    <img src="docs/logo/rhizo-logo.svg" alt="Rhizo" height="96">
  </picture>
</p>

<h3 align="center">An operating system for AI agents: clone them, pause them, move them, and keep them walled in.</h3>

<p align="center">
  <a href="#what-you-can-do-with-it">Examples</a> ·
  <a href="#try-it">Try it</a> ·
  <a href="#how-fast">Numbers</a> ·
  <a href="#where-it-stands">Where it stands</a> ·
  <a href="docs/overview.md">In depth</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/hero-dark.svg">
    <img src="docs/img/hero.svg" alt="Animation. An agent has to fix a failing test. It is cloned into five copies, each tries its own idea at the same time, the one that adds a retry passes and is kept, and the others are dropped." width="800">
  </picture>
</p>

Agents write code, install packages and open files. Each one needs a room of
its own that it cannot leave. **Rhizo is a small kernel, written in Rust, whose
rooms are made for agents.** We call them **cells**.

| | Container | MicroVM | Rhizo cell |
|---|---|---|---|
| Walls | one Linux kernel shared by all | a whole Linux for each agent | one small kernel made for agents |
| Start | fast | boots a system | microseconds |
| Clone a running agent | added from outside | copies the VM | built in, memory shared |
| Pause it, move it | added from outside | writes the whole VM | built in, only what it holds |
| Runs | Linux programs | Linux programs | Linux programs, [with limits](#where-it-stands) |

## What you can do with it

### Try many ideas at once

Your agent reached a hard choice. Clone it there, conversation and files
included, and let each copy try something else.

```text
[1]> /fork 5        five copies of this conversation
[1]> /switch 3      talk to the third
```

Copies share memory until they change it, so they cost almost nothing:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/memory-dark.svg">
    <img src="docs/img/memory.svg" alt="Animation. A warm agent holds six pages of memory. Three copies point at the same six pages. Copy 1 and copy 3 each write to one page and get their own version of it. Four agents take eight pages of memory instead of twenty-four." width="800">
  </picture>
</p>

### Pause an agent and carry on elsewhere

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/travel-dark.svg">
    <img src="docs/img/travel.svg" alt="Animation. An agent on a laptop does steps 1, 2 and 3, is saved to the file agent.snap, and is loaded on a server, where it carries on with steps 4, 5 and 6." width="800">
  </picture>
</p>

```bash
rhizo suspend 7 && rhizo save 7 agent.snap    # on your laptop
rhizo load agent.snap                         # on the server
rhizo resume 1                                # it goes on where it was
```

### Run code you do not trust

A cell reaches nothing until you say so: no internet, no other agents, none of
your files.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/walls-dark.svg">
    <img src="docs/img/walls.svg" alt="Animation. An agent in its cell tries to reach four things. Your model is allowed, so it gets through. The internet, another agent and your own files are not, so the wall stops it." width="800">
  </picture>
</p>

```bash
rhizo run python --mem 256M --cpu-max 0.5 --deadline 10m \
  --file /app/job.py=@job.py -- /app/job.py
```

This script gets 256 MB, half a CPU and ten minutes. When it tries to go online:

```text
no internet: [Errno 13] Permission denied
```

### More examples

| You want to | You type |
|---|---|
| Run a program from a Docker image, without Docker | `docker save my-tool -o tool.tar`<br>`rhizo up --memory 512`<br>`rhizo run --image tool.tar`<br>It shows you what is inside and asks first, or says how much memory the VM needs |
| Open a page an agent serves | `rhizo run python --publish 8080:8000 …`<br>then `http://127.0.0.2:8080` |
| Keep files after the agent ends | `rhizo up --store data.img`<br>`rhizo volume create notes --size 1G`<br>`rhizo run python --volume notes:/notes:rw …` |
| Let it talk to your model and nothing else | `rhizo run python --egress model --llm http://127.0.0.1:11434 …` |
| See what each agent uses | `rhizo stats` |
| See everything that was refused | `rhizo audit tail` |

### Who it is for

- **Developers:** ten fixes tried at once, one kept.
- **Companies:** each customer's agent in its own cell, thousands on a server.
- **At home:** an assistant beside your own model, asleep until you call it.
- **Researchers:** freeze a run, then replay it from the same point.

## How fast

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/numbers-dark.svg">
    <img src="docs/img/numbers.svg" alt="Bar chart, shorter is better, bars to scale within each pair. Start a small program: Rhizo 9.26 µs, Linux process 657 µs. Copy a program that holds 50 MiB: Rhizo 1.74 µs, Linux process 301 µs. Python answers a request, from a warm copy: Rhizo 4.09 ms, Linux process 7.36 ms. Node.js answers a request, from a warm copy: Rhizo 6.15 ms, Linux, cold 59.00 ms. Boot the whole system: Rhizo 6.15 ms, Linux kernel 202.51 ms." width="800">
  </picture>
</p>

- **Thousands fit.** 10,000 busy cells run on a single virtual CPU.
- **Sleeping is cheap.** 50 agents, 45 of them asleep, take 6.6 MB together.
- **It loses too.** Loading a large agent from a file is 2 to 3 times slower than
  Firecracker, and a single agent alone takes no less memory.

Every figure comes from CI and can be repeated: [the comparison with
Firecracker](docs/comparison.md), [the ranges between
runs](docs/overview.md#the-numbers-in-ranges) and [the full
tables](#all-the-measurements).

## Try it

You need Linux with KVM. The first `rhizo up` builds the kernel and takes a few
minutes; later ones take under a second.

```bash
git clone https://github.com/davidsalvat/rhizo && cd rhizo
sudo apt-get install qemu-system-x86 gcc libc6-dev make zlib1g-dev
curl -LO https://www.python.org/ftp/python/3.13.18/Python-3.13.18.tar.xz
export RHIZO_CPYTHON_SRC=$PWD/Python-3.13.18.tar.xz
cargo build -p rhizo-cli && export PATH=$PWD/target/debug:$PATH
```

That is for this terminal. For the next ones too, once, from the same folder:

```bash
echo "export PATH=\"$PWD/target/debug:\$PATH\"" >> ~/.bashrc
```

**Without a model:**

```bash
rhizo up
rhizo run python -- -c 'print("hello from a cell")'
```

**Stop it, switch the machine off, carry on.** A program that counts, one step
a second:

```bash
rhizo run python --detach -- -uc $'import time\nfor n in range(1, 999): print("step", n); time.sleep(1)'
rhizo suspend 1
rhizo save 1 agent.snap
rhizo down                  # the whole virtual machine is gone

rhizo up
rhizo load agent.snap
rhizo resume 1
rhizo attach 1              # Ctrl+] stops watching, Ctrl+C ends it
```

It had printed up to `step 4`. The new machine goes on from there:

```text
step 5
step 6
step 7
```

**With your own model**, on your machine:

```bash
ollama serve & ollama pull qwen2.5:1.5b      # or llama-server
rhizo chat --llm http://127.0.0.1:11434 --model qwen2.5:1.5b
```

In the chat, `/fork 2` clones the conversation, `/switch N` changes copy and
`/suspend` leaves it for later. Everything else is in [the
demo](docs/demo.md), or in `rhizo --help`.

## Where it stands

**A proof of concept: do not use it in production.**

| Works today | Being built | Not yet |
|---|---|---|
| Python, Node.js, numpy, static and dynamic Linux programs | Docker images: more kinds, and straight from a registry | Programs that start other programs, shell scripts included |
| Clone, pause, save, move | Linux signals, in part | IPv6 |
| Limits on memory, CPU, network and time | Fair CPU shares over many CPUs | An installer, and an app for macOS and Windows |
| Volumes, published ports, an audit log | | Ready-made agents to download |
| Agents that create agents, with part of their own budget | | |
| Signed modules that add abilities, such as Python and numpy | | |

It runs on x86_64, under QEMU, Firecracker and Cloud Hypervisor. The Arm port is
frozen: its code stays, but nobody tests it.

## Security

- Each cell has its own memory, network and budget; every call it makes is
  checked.
- Hostile cells, files and network traffic attack the kernel in CI on every
  change.
- **No outside audit has been done.** Leaks through the CPU itself are closed in
  part only: give tenants who do not trust each other a VM each. `rhizo up`
  says what your machine leaves open.

What is protected, what was found and what is still open:
[`docs/security.md`](docs/security.md).

## Contribute

Every change starts as a short proposal, then comes with its tests and its
measurements. Any AI tool, or none, is welcome.

- **Run your own program in a cell** and tell us what breaks.
- **Tell us your use case** in an issue: real ones decide what comes next.
- **Measure it** on your own x86_64 machine.

Start with [`CONTRIBUTING.md`](CONTRIBUTING.md) and [`AGENTS.md`](AGENTS.md).

## Learn more

| | |
|---|---|
| [In depth](docs/overview.md) | what a cell does, how it is built, how it is measured |
| [Demo](docs/demo.md) | agents with your own model, step by step |
| [Families of agents](docs/cell-hierarchy.md) | agents that create agents, permissions, modules |
| [Security](docs/security.md) | threats, findings, what is open |
| [Vision](docs/vision.md) | where this is going |
| [Specs](openspec/specs/) | how each part behaves today |

## All the measurements

<details>
<summary>Charts and full tables of one benchmark run</summary>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/measured-dark.svg">
    <img src="docs/img/measured.svg" alt="Bar chart, lower is better, bars to scale within each comparison: a cell against a Linux process in the same kind of VM, and whole Firecracker VMs and gVisor sandboxes for scale. The values are in the tables below." width="800">
  </picture>
</p>

<!-- bench:start -->
Time from launching the VMM to the guest being ready (median, lower is better).
Rhizo prints its ready line at the end of boot; the reference is Firecracker's
CI Linux guest kernel with a minimal `/init` that prints the same line, booted
on the same machine with the same timing method.

<picture><source media="(prefers-color-scheme: dark)" srcset="bench/boot-time-dark.svg"><img src="bench/boot-time.svg" alt="Boot time: Rhizo vs a reference Linux guest"></picture>

| VMM | Rhizo median (ms) | Rhizo p90 (ms) | Linux median (ms) | Linux p90 (ms) | Runs |
|---|---:|---:|---:|---:|---:|
| Firecracker | 6.1 | 7.2 | 202.5 | 209.5 | 20 |
| Cloud Hypervisor | 9.6 | 14.3 | 115.0 | 142.5 | 20 |
| QEMU microvm | 45.3 | 45.6 | — | — | 20 |
| QEMU q35 | 60.5 | 62.7 | 186.1 | 194.1 | 20 |

### A cell against a Linux process, in the same kind of VM

Same machine, same run. Rhizo runs inside Firecracker, and so does the Linux guest of the middle column (the same static programs, as its `/init`): both sides pay the same virtualization. The last column is the same program on the host, one layer of virtualization less. Lazy resume brings pages back on first touch; eager restores every page before the program runs.

| Operation | Rhizo cell | Linux process, same VM | Linux process, host |
|---|---:|---:|---:|
| The `fork` call, holding 50 MiB written | 1.7 µs | 300.7 µs | 972.9 µs |
| Fork, then the child writes all 50 MiB and exits | 5.07 ms | 39.25 ms | 33.64 ms |
| Start a program and run it to its exit (`hello`) | 9.3 µs | 656.6 µs | 175.9 µs |
| Resume a suspended 8 MiB program: lazy / eager (CRIU on the host) | 0.7 µs / 1.7 µs | — | 5.64 ms (CRIU) |

### Whole VMs and sandboxes, for scale

A microVM or a sandbox starts or restores a whole environment (a VM, or a sandbox process with its own kernel), a larger scope than a cell: these figures show the scale, not a like-for-like speed-up. The microVM is a Linux guest in Firecracker (boot to its first output, or a snapshot restored by a new Firecracker process); the gVisor sandbox runs on the host.

| Operation | Rhizo cell | Firecracker microVM | gVisor sandbox |
|---|---:|---:|---:|
| Start a program and run it to its exit (`hello`) | 9.3 µs | 202.51 ms | 92.02 ms |
| Resume a suspended environment until it runs (eager for the cell) | 1.7 µs | 4.57 ms | 122.00 ms |

### A real interpreter

CPython (static, 3.13.18) answering one agent tool call (`cells/python/agent_demo.py`: JSON, regular expressions, dates; the standard library it imports compiled in the cell's own files), in a cell and as a Linux process in the same Firecracker VM:

| Started | Rhizo cell | Linux process |
|---|---:|---:|
| Cold, from its executable (interpreter start, imports, warm-up) | 22.55 ms | 27.27 ms |
| Forked from an interpreter frozen (cell) or kept (process) after the warm-up | 4.09 ms (5.5× faster) | 7.36 ms |

MicroPython (static, v1.24.1) answering one request (`cells/python/rhizo_demo.py`, imported from the cell's own files), in a cell in Firecracker:

| Started | Time |
|---|---:|
| Cold, from its executable (interpreter start, imports, warm-up) | 4.30 ms |
| Forked from a template frozen after the warm-up | 506.5 µs (8.5× faster) |

numpy and its OpenBLAS, installed from their PyPI wheels into a dynamically linked CPython, computing on arrays (`cells/python/numpy_demo.py`: a linear solve, a ufunc, a matrix product), in a cell and as a Linux process in the same Firecracker VM:

| Started | Rhizo cell | Linux process |
|---|---:|---:|
| Cold (interpreter start, `import numpy`, compute) | 81.17 ms | 89.47 ms |
| Forked from an interpreter frozen (cell) or kept (process) after `import numpy` | 13.94 ms (5.8× faster) | 19.56 ms |

Node.js (the official build, dynamically linked, run unmodified with `--jitless`) answering one agent tool call (`cells/node/demo.js`), in a cell and as a Linux process in the same Firecracker VM (Node.js cannot fork itself, so the process has no warm row):

| Started | Rhizo cell | Linux process |
|---|---:|---:|
| Cold, from its executable (`ld.so`, V8 start-up, warm-up) | 49.82 ms | 59.00 ms |
| Forked from Node.js frozen after its warm-up | 6.15 ms (8.1× faster) | — |

Environment: `ci`, KVM: yes, measured 2026-12-29. Regenerate with
`cargo xtask bench --readme`.
<!-- bench:end -->

</details>

## License

[MIT](LICENSE)
