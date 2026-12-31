# Cell hierarchy, capabilities and containment

This is a readable summary of two changes, both built:

- [`add-cell-hierarchy`](../openspec/changes/archive/2026-12-20-add-cell-hierarchy/): the
  tree, budgets, egress, handles, channels, views and covert channels;
- [`add-cell-modules`](../openspec/changes/archive/2026-12-21-add-cell-modules/): adding
  capabilities as child cells.

The decisions and the alternatives that lost are in each change's
`design.md`, and the requirements in its `specs/`. Both are built and
archived, their requirements folded into
[`openspec/specs`](../openspec/specs/) (see [Phases](#phases)). The user
approved the design with one rule: **design
for production, not just the proof of concept** (see
[Decisions](#decisions)).

## The problem

> Agents must be self-contained within their cell or their own hierarchy.
> We don't want agents talking to each other to work out how to reach the
> internet when they shouldn't, communicating through things like
> renaming files. Communication and sharing between agents must be
> possible but strictly safe.

Rhizo already isolates memory, files and registers. But today every cell
shares one loopback network, any cell can reach any address through the
network card, and a few kernel-wide resources leak information between
cells:

- free memory, reported by `sysinfo`;
- ports, taken in order from one counter;
- the page cache;
- `getpid`, which counts every cell ever created.

There is also no structure above the single cell.

## What we promise

The attacker is cooperating agents trying to collude across hierarchies,
and agents trying to reach network destinations they are not allowed to
reach.

1. **No authority without a grant.** A new cell holds nothing. Every
   channel, every cell handle, every shared folder and every way out to
   the network comes from its creator, the host or an explicit grant.
   Handles cannot be forged, and sockets cannot be handed to another cell.
2. **Egress is enforced per socket.** A socket keeps the policy of the
   cell that made it. A cell with no egress can never make the network
   card send a byte, whatever it tells anyone.
3. **No storage channels between domains.** Apart from elapsed time,
   nothing a cell observes depends on what another domain does.
4. **Timing channels are reduced, listed and measured, not closed.** On
   shared CPUs and caches they cannot be closed. They carry information
   slowly, never authority or reach. For more, use separate VMs or
   exclusive CPUs.

So two colluding agents in different domains can signal each other only
slowly, through timing. Together they can reach at most the union of
their own egress policies, never more.

## The tree

```text
host
├── agent A          (root: domain 1)   egress: model, 1 GiB, 8 cells
│   ├── tools        egress: none, 256 MiB   ── channel ── A
│   └── python       (module)  egress: none
└── agent B          (root: domain 2)   egress: allowlist
```

- The host is the root. Each child of the host roots a **domain**.
- A cell created at a cell's request is its child.
- **Authority flows down.** A cell can suspend, fork, resume or kill only
  its descendants, and never act on its parent.
- **Re-parenting and promotion to root** are done by the parent, an
  ancestor or the host, never by the child. A control handle is never
  given to the cell it controls.
- **When a parent ends**, its children end with it (`cascade`, the
  default) or become roots (`promote`), as their creator chose.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="img/hierarchy-dark.svg">
    <img src="img/hierarchy.svg" alt="Built: the cell hierarchy; the tree, its domains, budgets, egress policies, CPU shares by weight, the audit log, handles, channels, shared views and cells creating cells. The host is the root; each of its children roots a domain. In domain 1, agent A (egress to the model only, 1 GiB and 8 cells) has two children with no egress, tools and a python module, each reached over a channel. In domain 2, agent B (allowlist egress, 512 MiB and 4 cells) has a worker child. A wall separates the domains. Authority flows down; budgets are carved from the parent; there is no shared loopback, files or counters between domains; egress is checked on every socket and only narrowed, by default none; handles carry rights that only shrink. Timing channels on shared CPUs remain, listed and measured." width="800">
  </picture>
</p>

## Budgets: no fork bombs

A child's memory, CPU time, sockets and number of descendants are carved
from its parent's budget when it is created, and come back when it ends,
except the CPU time it used: that is spent, for its parent too.

- A subtree can never hold more than its root was given.
- Children are reserved, only: siblings never compete, so one cannot
  tell what the other uses. There are no shared pools. The budget record
  keeps a mode field so pools could be added later, with their own
  analysis.
- A root with a memory limit is reserved. The kernel admits roots against
  what it can really give, so one domain's use never shows in another's
  errors.
- File data and kernel records now count against the memory limit too.
- **Accounting is cheap.** A use is charged only to the cell that makes
  it, one addition in its meter. Unlike cgroup v2, nothing walks up the
  tree per page: the walk happens once, when a child is carved out.

## CPU shares and caps

- **Domains share CPUs by weight, not by number of cells.** Each cell has
  a CPU weight (default 100). A domain of 16 busy cells and a domain of
  one busy cell, with equal weights, get half the CPU each. Inside a
  domain, weights are flattened along the tree; an idle part's share goes
  to the busy ones.
- **A CPU cap** (`--cpu-max 1.5`) bounds a whole subtree's rate. A child's
  cap is at most its parent's, and is the parent's if it names none.
- **A cap or a deadline on an inner cell binds that cell and what it
  starts, not the cells above it:** they can move its children out or run
  the same program themselves. To bind a whole agent, put it on the root of
  its domain.
- **Cost:** none with one domain per CPU; a pick among domains otherwise,
  measured (`cell.switch_ns`, `sched.domain_share_pct`). A tree without
  caps pays nothing for them.
- **Not a guarantee.** How much CPU a domain gets right now still depends
  on the others' load (a timing channel). For CPUs nobody else touches,
  use an exclusive CPU set.

## Networks and egress

- **Loopback becomes private per cell, and is never shared.** 127.0.0.1 in
  one cell is not 127.0.0.1 in another. That includes siblings and fork
  copies: cells talk to each other only through channels. A TCP tool
  server in another cell is reached through a small relay that carries
  TCP over a channel.
- **The network card is behind address translation in the kernel.** The
  card ports are random and no cell sees them, so ports cannot signal.
- **Egress policy per cell:**
  - `none`;
  - `model`, the model endpoint the host names;
  - an allowlist of address and port rules;
  - `full`.

  The policy is enforced in the kernel's sockets, inherited down the tree
  and only narrowed. **The default is `none`**: `rhizo chat` and agent
  templates pass `--egress model` explicitly. Denied connections get
  `EACCES` and are recorded in the audit log. Inbound datagrams from
  outside the policy are dropped.
- **A deny floor under every policy**, `full` included. By default it
  holds the host's own addresses, private and reserved networks, loopback,
  link-local addresses (cloud metadata) and the card's network. On QEMU's user
  network the gateway leads to the host's 127.0.0.1, so no cell can
  reach a database or development server on the host. The only
  exceptions:
  - the model endpoint `--llm` names, for that cell, its copies and those
    of its children whose own policy names that endpoint;
  - the package proxy, for builder cells;
  - what `rhizo up --model` and `--allow` open, for every cell whose
    policy allows it.
- **The kernel knows addresses, not names.**
  - Allowing a DNS resolver allows exfiltration through DNS names.
  - An address shared by a CDN reaches every site behind it.
  - For name-level rules, give cells only the address of a host-side
    proxy.

## Handles and channels

| Object | Rights |
|---|---|
| A cell | observe, input, message, control, signal |
| A channel endpoint | send, receive, carry |
| A view | read, write |

- Rights can only be reduced (attenuation).
- Handles move only over channels.
- A cell can revoke what was derived from a handle it holds, and the host
  any handle.

**Channels** are kernel message queues: bounded, copied by the kernel,
with no shared memory. To an unmodified Linux program a channel is a
connected `AF_UNIX` `SOCK_SEQPACKET` socket, so `read`, `write`, `poll`,
`epoll` and `SCM_RIGHTS` work as on Linux. A program finds its channels
in `/run/rhizo/`, a read-only directory in its own files:

```python
import socket
s = socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET)
s.connect("/run/rhizo/chan/tools")
s.send(b'{"op": "search", "q": "..."}')
print(s.recv(65536))
```

**Exposure ceilings stop proxying.** The kernel refuses a grant that
would let a cell's information reach a cell with more egress than that
cell is allowed. A `none` agent cannot be given a channel to a `full`
agent unless its parent deliberately raises its ceiling. This is the
"talk to each other to reach the internet" case, closed by the kernel
rather than by advice.

## Accelerators

Rhizo is not CPU-only. Following `add-accelerators`, a broker on the host
owns every GPU, NPU and hardware partition, and binds each to one domain
at a time. Cells never touch a device; they hold an accelerator handle:

- rights `infer` (model sessions on the models it lists), `compute`
  (compute sessions) and `stats` (its subtree's use);
- narrowed by derivation only: fewer rights, fewer models, a smaller
  budget;
- no cell holds one unless it was granted;
- device memory, KV bytes, device time and sessions are budgets carved
  from the parent, like memory;
- a device the hardware cannot partition stays in one domain, which the
  broker enforces;
- copies do not inherit the handle (their open sessions are forked by the
  broker).

## Shared files

- A **snapshot view** gives another cell a read-only, copy-on-write copy
  of a directory as it is now. It is cheap, and nothing flows afterwards.
- A **live view** shares a directory, read-only or read-write, between its
  owner and the cells it was granted to.
- A view cannot be escaped: `..` stops at its root and renames across its
  edge fail.
- No program starts from a directory shared live, for its owner either. Once
  another cell could write there and it holds a symbolic link, that lasts: also
  with the view revoked, and in a cell loaded from a file. Copy the directory
  to another place to start programs from it, or give a snapshot view instead.

**Renaming files cannot signal.** Each cell has its own file tree. There
is no shared namespace except the views someone granted on purpose.

## Sharing memory between domains

Memory is shared by content (one frame for the same bytes) **only inside
a domain**: the domain is part of every content key, as vLLM's
`cache_salt` is part of its cache key. That covers frames of
snapshots, and any later KV or prompt cache. A page of a cell's own file is
a copy for each cell that maps it.

- **Across domains, only public objects** are shared: executables and
  libraries the host publishes, read-only template and index files, and
  published templates (signed modules among them). They are loaded when
  published. Short of memory, pages no cell maps give way; the next map of
  one fills it again for every cell.
- **Nothing is ever merged by scanning memory.**
- **Why:** page merging plus Rowhammer gave Flip Feng Shui; deduplication
  timing breaks ASLR between VMs; prompt-cache timing leaked prompts
  between users at 8 of 17 API providers, and OpenAI and Anthropic now
  isolate their caches per organization.
- **Cost:** private data is no longer shared across domains (a promoted
  cell or a fork into another domain copies what it shared). Libraries
  stay shared, one copy for every domain.

## Randomness in copies

The kernel gives each copy its own `getrandom`. But generators in user
space (Python's `random`, Node's `Math.random`, OpenSSL's pool) are
memory, so a fork, a template copy or a second load of a snapshot copies
them. Copies are told, in three ways:

- `/run/rhizo/generation`, a counter that changes in every copy (the
  cell's VMGenID);
- `MADV_WIPEONFORK` pages read as zero in every kind of copy, as on Linux;
- a copy's `getpid` differs from its source's, which OpenSSL checks.

The shipped CPython and Node.js templates reseed when the counter
changed: two children of one template draw different numbers.
**Templates hold no secrets**: the host gives a secret to each copy after
the copy, and the kernel refuses to publish a template of a cell that
reached the network or received a message, unless the host attests it
(audited). What copies still share with their template: Python's string
hash seed, the stack-protector value and the address layout, as with any
fork server.

## The covert-channel inventory

The design lists 42 shared resources, each with what it can leak and what
is done about it. In short:

| Closed (no longer shared, or partitioned) | Accepted and measured (timing) |
|---|---|
| Loopback network and ports, card ports, socket pool, free memory (`sysinfo`), kernel heap and file data, page cache (published pages only), template frames (only published templates, held while shared), cell identifiers, the cell table, error codes, accelerators (one domain per device or partition) | CPU contention and scheduling (with weights and caps), hardware caches and TLB, 2 MiB block availability, the card's queues and neighbour cache, kernel locks |

The phase 1 benchmarks measure a CPU-contention channel between two
domains, with and without exclusive CPU sets (`covert.cpu_bps`,
`covert.cpu_sets_bps`), and [`security.md`](security.md#colluding-cells-add-cell-hierarchy-phase-1)
publishes the inventory with those figures.

## Exclusive CPU sets (production option)

The host can give a domain CPUs of its own (`rhizo run --cpus 2-3`). Its
cells run only there and no other cell does. That takes the scheduler and
the core-private caches out of the timing channels.

- **Not the default.** It costs density: the CPUs stay idle when their
  domain is idle, and work is never stolen across the set's edge.
- **For isolation, not speed.** Two domains that talk a lot do better on
  one CPU, even where the kernel issues a predictor barrier between them:
  a channel round trip there took 2.9 µs with the barrier, and 56 µs with
  a CPU for each, since every message wakes an idle CPU (Xeon 6975P-C, a
  VM inside a VM; no figure for bare metal).
- **Rules.** The boot CPU and at least one other CPU stay shared.
- **What it leaves shared:** the last-level cache, memory bandwidth, the
  kernel's locks and the card.
- **Host side.** For it to mean anything, each vCPU must have a physical
  core of its own: `rhizo up --pin`, on every VMM. Without it `rhizo`
  warns when it gives a set, and on a VM started with `--production` it
  refuses.
- **Measured.** Under KVM, about 12 bits per second pass on a shared CPU
  (`covert.cpu_bps`) and 8 to 12 with sets (`covert.cpu_sets_bps`): sets
  narrow the channel but do not close it on the CI runners, whose vCPUs
  are not pinned. Whether pinning closes it needs a dedicated host (an
  open question of D17).

## Tenants hostile to each other: one VM each

Domains share one kernel, and that kernel's memory maps every domain. A
CPU bug that lets a cell read kernel memory, known or not published yet,
reads the other domains' too, and so does a bug of the kernel itself.

- **One `rhizo up` per tenant** when tenants may attack each other: a VM
  is a boundary the hardware keeps. Within it, domains keep apart the
  agents of one tenant.
- **`rhizo up --pin`** on each, so that no two vCPUs of a VM share a
  core, and **cores of its own for each VM**: `--pin` takes the first
  cores it may use, so two VMs started alike get the same ones. Start each
  under `taskset` with both hyperthreads of its cores, and no other work
  there.
- **A host each** for the highest value: VMs of one host still share its
  last-level cache and its memory.
- **What `rhizo up` reports.** It warns of what the kernel does not see
  of the CPU, such as controls the VMM hides. On such a machine a VM per
  tenant matters more.

## Audit log

The kernel reports every grant, revocation, re-parent, promotion, policy
or limit change, cell creation and end, refused tree request and egress
denial to the host.

- **On the host.** `rhizo` appends the records to
  `~/.rhizo/audit/` (or `/var/log/rhizo/`) as JSON lines, each carrying
  the hash of the one before, so `rhizo audit verify` detects edited,
  removed or missing records.
- **Never blocking.** Cells never wait for the log. A full kernel buffer
  (64 KiB) drops records, counts them and reports the count. Repeated
  egress denials are folded to one record per cell and second.
- **Forwarding.** Production deployments forward the files to an
  append-only store.

## Limits and failure modes

Every structure has a bound, for example:

- tree depth 16;
- 1024 children per cell;
- 256 handles and 128 channels per cell;
- grant chains of 16;
- 64 rules per policy;
- 64-byte labels.

Exceeding one gives a clear error (`EMLINK`, `EMFILE`, `EINVAL`, `EDQUOT`)
and changes nothing. Tree operations are atomic: a fork into four that
fails after two undoes the two. If the host's link is lost, cells keep
running, and requests that wait for the host are refused at their
deadline.

## Upgrades

- **Snapshots.** The kernel reads the current snapshot format and the one
  before it. `rhizo snapshot upgrade` converts older files one version at
  a time, filling new fields with their safest values (egress `none`, no
  handles).
- **Protocol.** `rhizo` speaks the current protocol version and the one
  before it, and refuses older kernels with the upgrade steps:
  1. suspend and save;
  2. `rhizo down`, `rhizo up` with the new kernel;
  3. upgrade the files;
  4. load.

## Snapshots, forks and other machines

- The tree position, budget, egress, ceiling and handles are cell state
  and go into snapshots (format versions 11 to 13).
- A **fork** by the host or an ancestor makes siblings with the same
  policy and their budget carved again. The copies inherit derived
  handles. Channels to cells outside the copy read as reset, and the
  copies have no children.
- A **snapshot loaded from a file** carries no authority. The host places
  it. Its egress is narrowed to its new parent's and its limits capped.
  Its handles are dropped unless the host binds them by name and says
  their rights (`rhizo load file --bind tools=12:message`). The cell gets
  those the file also asks for, and `rhizo load` prints both. Without
  rights it is `observe`; with none in common the load is refused.

## Commands

```text
rhizo run python --parent 3 --egress model --mem 256M --cells 4
rhizo ps --tree
rhizo stats 3                            # its CPU time, memory, sockets, sessions
rhizo reparent 7 --to root
rhizo policy 7 --egress allow:tcp:10.0.2.2/32:8080
rhizo grant channel 3 7 --label tools
rhizo grant view 3:/data 7:/mnt/data --snapshot
rhizo revoke G
rhizo scope 3 --socket ./agent3.sock   # a host socket limited to 3's subtree
rhizo scope 3 --socket ./ci.sock --save # its clients may also save the cells
rhizo kill 3 --tree
rhizo run agent --egress model --cpus 2-3 # an exclusive CPU set
rhizo audit tail --cell 7                # who granted what, what was denied
rhizo snapshot upgrade old.snap new.snap
```

`rhizo ps`, `rhizo grants` and `rhizo approvals` read the list in parts,
so it has no size limit. It is not a picture of one instant: a cell that
was there throughout is shown, once, and one that started or ended
meanwhile may or may not be. `rhizo ps --tree` shows a cell whose parent
moved or ended meanwhile at the top level.

`rhizo stats` reads what each cell uses the same way, and wakes no cell. The
kernel counts CPU time from the first question on, so that one says
`counting`; it stops once nobody asks for ten minutes. A copy's memory counts
all that it maps, shared or not, so the rows can add up to more than the VM
has. `rhizo stats --json` prints one object a line for programs, with `null`
for what the kernel does not know. A scoped client gets the use of the cells
of its subtree, and no figure in it says what other domains hold.

A client of a `rhizo scope` socket speaks the control protocol. With a
`save` or a `load` it passes a file or a pipe (`SCM_RIGHTS`), which the
bytes go to or come from. The address in its request is not used: the
kernel connects to `rhizo scope` only. A transfer without a descriptor is
refused, and at most 4 run at once. `rhizo scope` keeps the bytes in a file
of its own on their way, in the state directory: the whole load before it
asks the kernel, the whole save before the client gets a byte. So a slow
descriptor delays its own request alone. No transfer is larger than the VM's
memory, and the disk needs room for them: one that would leave less than
256 MiB free there, for the audit log, fails. On a `tmpfs` they take the
host's memory.

One `rhizo scope` serves 64 clients at once and tells one more so. Of the
requests of all scopes, 16 at most are on their way to the kernel, 8 of one
scope. The others wait, each scope in its turn; none is refused for it, and
the operator's requests do not wait for them.

A scope's client cannot save a cell or a template, only drive the cells and
read what they print: the kernel refuses each save and audits it. With
`--save` it can take the memory of the cells in the subtree out, keys
included, to a file of its own. The audit log then has the kernel's record of
the save: the cell, the size and CRC-32C of the bytes, and the scope, but not
the file. The client gets no byte before that record is in the log. A save
whose record cannot be kept is refused, whoever asks.

A cell creates children (phase 4) through `/run/rhizo/kernel`, a channel
to the kernel granted with rights (`spawn`, `channel`, `derive`,
`revoke`, `narrow`).

## Modules: capabilities as child cells

Adding Python, numpy or Node.js to an agent means forking a child cell
from a warm template and talking to it over a channel. The module's
memory is never merged into the agent.

```text
agent ── add numpy ──► kernel: on the whitelist? within budget? egress?
                        └─ sensitive? ask the parent or the operator
agent ◄── /run/rhizo/chan/np ── child cell (copy of python+numpy template)
```

- **Templates form a tree** (`python` → `python+numpy` → `+pandas`) that
  shares memory copy-on-write, in memory and on disk (delta files).
  Loaded modules are public objects, shared by every domain, and each
  module child reseeds after its copy.
- **The CPU time modules use is spent**: from the agent's module budget
  and its own limit, whichever way a module ends. An agent cannot buy more
  by adding the same module again.
- **File-only modules** are read-only views.
- **The agent adds modules itself**, within a whitelist and a budget set
  when it was created. Sensitive modules, and anything that would give
  the child egress, wait for the parent's or the operator's approval.
  A module never gets more egress than the agent: **adding `requests`
  grants no internet access.**
- **A root agent's sensitive modules always wait for the operator.** No
  policy can make them automatic.
- **A module child starts with nothing**: an empty module policy and no
  `spawn` right, so an `add` it sends is refused with `EACCES`. Modules
  run model-generated code and are the least trusted cells. When one
  needs another capability, it asks its agent over their channel. The
  agent, which sees the whole task, decides; if it agrees, it adds the
  module as its own child, a sibling of the requester, and may pass the
  requester an attenuated handle (message only). The tree stays flat and
  the budget stays whole. **Delegation is opt-in**: an orchestrator-style
  agent may give a module a subset of its whitelist and a slice of its
  module budget, and the module's adds become the agent's grandchildren.
  At every level budgets are carved from the parent, egress never exceeds
  the parent's, sensitive modules wait for the parent or the operator,
  and the depth limit of 16 holds. Each delegation is audited and shown
  by `rhizo ps --tree`.

  ```text
  default: the module asks its agent      opt-in: the agent delegates
  agent                                   agent
  ├── browser ─ "need documents" ─► agent └── coder   (delegated: python,
  │      ◄─ cell/docs, message only                    numpy; 2 children)
  └── docs     (added by the agent)           ├── python   (grandchild)
                                              └── numpy    (grandchild)
  ```
- **The catalogue holds only signed modules.** They are snapshot files
  plus a manifest, signed with minisign (Ed25519).
- **Key management.**
  - Secret keys stay with the operator: an encrypted key file, or an
    HSM or KMS behind a signing command. Cells, the kernel and builders
    never see them.
  - Trusted public keys carry a purpose and a validity.
  - `rhizo keys rotate` re-signs the catalogue and gives the old key a
    grace period.
  - Revocations go into a list signed by an offline revocation key, whose
    sequence number prevents rollback.
- **A builder cell is the only way into the catalogue.** It runs in its
  own domain. Its only egress is **Rhizo's own package proxy**
  (`rhizo proxy`) on the host, which:
  - serves only the files the build's lockfile names, from the
    configured index over verified TLS;
  - checks each file's pinned SHA-256 before serving a byte;
  - takes a token per build;
  - listens only where the guest reaches the host;
  - logs every request.

  The builder installs from that lockfile. Two builds
  must give the same file tree, and the result is signed after the
  operator reviews it. `pip install` inside an agent stays private to
  that agent's tree.
- **A small static chat agent**, the default of `rhizo chat`, talks to
  the model without CPython, and adds the `python` module only when the
  model asks it to run a snippet (`--agent python` keeps the CPython
  agent).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="img/modules-dark.svg">
    <img src="img/modules.svg" alt="Built, with Python and numpy in the catalogue so far; the other abilities shown are next. A small static chat agent starts with egress to its model only. Each task that needs an ability adds a child cell, forked from a signed, warm template and reached only over a channel: “Analyse this sheet and chart it” adds data analysis (Python, pandas, plotting), egress: none; “Fix the failing test in my repo” adds coding tools (git, Node.js, a test runner), egress: proxy only; “Check this on a website” adds web browser (headless Chromium), egress: allowlist; “Read these invoices” adds documents (PDF reader, OCR), egress: none; “Update the customer record” adds your own tools (your MCP servers: CRM, database), egress: you set it, within the agent's. The web browser is the sensitive one: the parent or the operator approves it first, and it may reach only allowed sites. Children fork in milliseconds from templates that share their base runtime (measured for CPython and Node.js). Templates are built by a builder cell through rhizo proxy from a lockfile and signed by the operator. Every child talks only to its agent, over a channel, with a budget carved from the agent's and never more egress; what the browser reads stays in that agent's tree." width="800">
  </picture>
</p>

## Phases

| Phase | Status | What | Key tests | Key benchmarks |
|---|---|---|---|---|
| 1 | Built | Tree, reserved budgets, CPU weights and caps, private loopback, address translation on the card, egress with the floor, storage channels closed, sharing bounded by the domain, copies told to reseed, scoped host access, CPU sets, audit log, limits, upgrades | Differential colluders in two domains, egress per level, fork bomb, forged snapshot authority, copies draw different random numbers, domains share by weight | No regression on system calls, switches, forks, loopback, network; `net.egress_check_insns`, `covert.cpu_bps`, `sched.domain_share_pct` |
| 2 | Built | Handles (accelerators among them), channels, exposure ceilings, subtree snapshots | Forged handle numbers, rights cannot grow, sockets cannot be passed, proxy past the ceiling, revocation everywhere | `cell.channel_rtt_us` (not above loopback), `cell.handle_pass_us`, `cell.revoke_us`, `cell.grant_us` |
| 3 | Built | Snapshot and live views | Renames do not signal, climbing out of a view, writing through read-only | `cell.view_grant_us`, `cell.view_read_us` |
| 4 | Built | Cells creating cells | Fork bomb from inside, a child cannot escape | `cell.child_spawn_us` |
| Modules | Built | Module policy, approvals, signed catalogue with key management, package proxy, builder, static chat | `requests` grants no internet, signatures, confined builder, private pip | `module.add_us`, `module.extra_bytes`, `chat.static_bytes` |

## Decisions

The user approved the recommendations, with the rule **design for
production, not just the proof of concept**:

1. **Pooled children:** not offered; reserved only, with room to add pools
   later.
2. **Default egress of a root:** `none`. `rhizo chat` and agent templates
   pass `--egress model`.
3. **The host's 127.0.0.1 through the gateway:** denied by every policy by
   default, except the model endpoint granted explicitly.
4. **Exclusive CPU sets per domain:** a supported production option, not
   the default, with its cost stated.
5. **Siblings and loopback:** no shared loopback; siblings talk only
   through channels.
6. **A root agent's sensitive modules:** always the operator's approval.
7. **The builder's package proxy:** Rhizo ships its own minimal proxy
   that enforces the lockfile's allowlist and checks pinned hashes.
8. **The static chat agent:** the default of `rhizo chat` once it exists.
9. **What a module child gets:** an empty module policy and no `spawn`
   right; it asks its agent, which adds a sibling. Delegation of a
   subset of the agent's whitelist and budget is opt-in.

From a later review of the state of the art:

10. **Content sharing bounded by the domain:** only inside a domain;
    across domains only public objects, loaded when published, never by
    scanning memory. Private data is no longer shared across domains;
    libraries stay shared.
11. **Randomness after copies:** a copy generation, `MADV_WIPEONFORK` in
    every copy, a distinct `getpid`; templates reseed and hold no
    secrets.
12. **CPU and memory quotas per tree:** charged to the using cell only;
    CPU weights between domains and caps per subtree.
13. **Accelerators:** a handle with `infer`, `compute` and `stats`,
    narrowed by derivation, with carved budgets and exposure checks;
    devices and partitions stay with the broker of `add-accelerators`.

The production requirements that came with these decisions are:

- key management for signing;
- the audit log;
- limits and failure modes;
- the upgrade path for snapshots and the protocol.
