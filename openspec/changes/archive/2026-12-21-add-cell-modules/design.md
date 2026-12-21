# Design

This design builds on `add-cell-hierarchy`. It uses that change's
ownership tree, carved budgets, egress policy, handles, channels, views
and kernel endpoint, and adds no new isolation mechanism. Its decision
numbers (D1 to D16) are cited as `H-Dn`.

The user's decisions, which this design takes as given:

1. Capabilities are connected child cells. The agent's memory is never
   merged with a module's.
2. The agent adds capabilities itself, within a whitelist and a budget
   set when it is created. Sensitive modules need approval. A module
   never gets more than its parent.
3. The shared catalogue holds only signed modules. Promotion into it goes
   through a builder cell, with operator approval. The host holds the
   keys.
4. A small static chat agent, with Python added only as a capability.

Decided after the first review, with the rule **design for production,
not just the proof of concept**:

5. A root agent's sensitive modules always need the operator's approval
   (D2).
6. The builder's package proxy is production-grade: Rhizo ships its own
   minimal proxy on the host, which enforces the index allowlist and
   checks pinned hashes (D5a).
7. The static chat agent becomes the default for `rhizo chat` once it
   exists (D6).
8. Key management for signing (generation, rotation, revocation, where
   keys live) is specified (D4a). Module events go to the audit log of
   H-D18.

Decided after the second review:

9. A module child gets an empty module policy and no `spawn` right by
   default. When it needs another capability, it asks its agent, which
   adds it as a sibling if it agrees (D3a).
10. Delegation is opt-in: an agent may give a module a subset of its own
    whitelist and a slice of its module budget, for orchestrator-style
    agents (D3a).

## D1. A module is a template, used as a child cell

A **module** is a frozen cell (a template) with a manifest. Adding it to an
agent means:

- the kernel copies the template as a child of the agent, with its limits
  carved from the agent's module budget (H-D4);
- the kernel creates a channel between the two (H-D10);
- the agent holds the channel at `/run/rhizo/chan/<label>` and a control
  handle on the child at `/run/rhizo/cell/<label>`;
- the child runs the program its manifest names, already warm (it was
  frozen after its warm-up), and serves requests on its end of the
  channel, `/run/rhizo/chan/parent`.

Nothing is merged into the agent: the agent's memory, files and egress are
unchanged. Removing the module is killing the child, which gives its
budget back. A module child has no module policy of its own unless its
whitelist entry gives it one (D3), so modules do not add modules by
default.

**Sub-templates.** Modules form a tree: `python` → `python+numpy` →
`python+numpy+pandas`. A sub-template is made by copying its base template,
installing into the copy, warming up and freezing. It therefore shares
with its base every page it did not write, copy-on-write
(`add-shared-snapshots`). An agent that asks for `pandas` gets one child,
from the deepest template that provides it. It does not get three
children.

**Module templates are public objects** (H-D21). A loaded module is
published: immutable, holding no secret (D5), and the only kind of
template whose frames copies in many domains share. Its mapped files'
pages are loaded at publication, so adding a module in one domain never
shows in another's page faults. Everything a module child writes is
private to its domain.

**A module child reseeds after the copy** (H-D22). Every add is a copy of
a template, so the module's server (`rhizo_module.py`, `rhizo-mod`)
reads `/run/rhizo/generation` before each request and, when it changed
since the warm-up, reseeds what the interpreter keeps in memory
(`random.seed()` for `repl:python`) before running anything. Two module
children of one template never draw the same numbers. The string hash
seed stays the template's (H-D22). (Amended with task 1.4a.) The `exec`
server in `rhizo-mod`'s `rhizo_mod.h` has no interpreter, so it keeps
no generator to reseed. A command that keeps one in memory, such as
libc's `random`, reseeds it itself from `/run/rhizo/generation`, as any
program copied from a template does (H-D22).

**File-only modules** (pure Python packages, datasets, prompts, models'
tokenizer files) are not cells. They are read-only snapshot views
(H-D11), mounted at `/opt/modules/<name>` in the agent, or in its
`python` child when the manifest says the files are for Python. Their
blocks come from a file set the host holds, so they are shared across
domains without creating a channel (H-D12, item 10).

How the kernel adds one (task 1.5):

- The module table holds the module's files as a snapshot view, taken
  when the host loads it, and the module its files are for, if any
  (`files_for`).
- `add` checks the whitelist, the catalogue and approval as for any
  module. It makes no child and no channel, and replies 0. It uses
  nothing of the module budget, because the view's blocks stay the host's,
  shared copy-on-write.
- The view is mounted read-only at `/opt/modules/<name>`, with `/opt` and
  `/opt/modules` made if missing. It goes in the requester or, when the
  module's files are for another module, in each of the requester's
  module children of that module. The requester has no `chan/` or `cell/`
  entry for it.
- Refusals: `ENOENT` when the files are for a module the requester has no
  child of; `EEXIST` when something is already at the mount point (the
  module added twice); `EINVAL` for an add that delegates a policy, since
  there is no child to hold it.
- A file-only module cannot be removed while the cell lives. It goes with
  the cell's files.

**What a module offers** is named by its manifest's `interface`. Two
interfaces are defined. Both use JSON messages on the `SOCK_SEQPACKET`
channel, so any language can drive them:

- `exec`: run a command line in the module cell with given standard input
  and files; reply with its output, errors and exit status.
- `repl:<language>` (`repl:python`, `repl:node`): evaluate code in a
  session that persists between requests. This is the contract that
  `agent_chat.py`'s snippet tool implements today (output capped, time
  limit, the value of the last expression).

Each request carries an `id`, and its reply carries the same `id`. Files
travel in messages up to 64 KiB. Larger files go through a snapshot view
that the agent grants the child (`/in`, read-only), or one the child
grants back (`/out`). A child granting its parent a view is allowed: the
parent is an ancestor.

**The messages** (task 1.4). Each is one JSON object in one channel
message.

- `repl:python`: a request is `{"id": N, "code": TEXT}`, with `"seconds"`
  for its time limit (10 by default). The reply is `{"id": N, "output":
  TEXT}`: what the code printed and, as in the REPL, the `repr` of a last
  expression that is not None, capped at 4000 characters, exactly as the
  snippet tool returns it. Unlike the snippet tool, the session persists:
  names one request defines stay for the next.
- `exec`: a request is `{"id": N, "argv": [TEXT...], "stdin": TEXT}`, with
  `"files": {PATH: TEXT}` written into the module cell first. The reply
  is `{"id": N, "stdout": TEXT, "stderr": TEXT, "status": N}`.
- A message that is no such request gets `{"id": N, "error": TEXT}`, with
  `id` null when it has none.

`rhizo_module.py` is both the Python client (`add`, and a module's
requests) and the `repl:python` server: run as `rhizo_module.py serve
repl:python MODULE...`, it imports each module (its warm-up), says `warm`,
pauses while the host freezes it, and then each copy serves
`chan/parent`. `rhizo-mod` (`cells/c/rhizo-mod.c`) is the static
client for shells and other languages: `rhizo-mod add MODULE[@VERSION]
LABEL [REQUEST...]` adds the module, prints `added N`, then sends each
request as given and prints each reply on its own line. Its C client and
the `exec` server loop are in `cells/c/rhizo_mod.h`, which a C agent
(D6) and an `exec` command include. Each output a reply carries is kept
up to 16 KiB, so the reply fits in one message.

**How `exec` runs a command** (task 1.4, decided by the coordinator). A cell
has no processes: `clone` of a new process is refused, and there is no
`execve`. A module child also has no `spawn` right (D3a), so it cannot
start the command as a child cell either. So an `exec` module's entry
program *is* the command, linked with `rhizo-mod`'s server loop. Each
`run` request calls the command's `main` in the same program, with the
standard input and files given, and replies with what it wrote and its
exit status.

- The limitation: a command must be built with `rhizo-mod`'s server. An
  arbitrary prebuilt binary cannot be an `exec` module.
- State persists between runs: whatever a run leaves behind (statics,
  open files, written files) is there for the next run of the same
  module child. It is the simpler choice, and it is safe. A module child
  serves only the agent that added it, and every add is a fresh copy of
  the template, so nothing crosses between agents or domains. It costs
  nothing per run. An agent that wants a clean command kills the child
  and adds it again, at the cost of one `module.add_us`. Restoring the
  module from its template after each run would cost that on every run,
  and it would take a kernel path that no module child has.
- Not chosen: `execve`, or a one-shot right to start a program, in
  cells. It would grow the ABI and the `cells` spec for one interface.
  It can be revisited if a later task needs it.

Alternatives:

- **Load the interpreter into the agent's own memory** (layered images,
  `dlopen` of a runtime). Rejected by the user: a module's code would run
  with the agent's memory, files, sockets and egress, and could not be
  removed, metered or killed alone.
- **One child per layer** (`python`, `numpy` and `pandas` as three
  cooperating cells). Rejected: numpy must live in the same address space
  as the interpreter that imports it.

## D2. How an agent asks for a capability

The agent asks the kernel through its kernel endpoint, which needs the
`modules` right (a new right of the endpoint, H-D9). A cell given a module
policy (D3) gets an endpoint with that right, even if it has no `spawn`
right. A small client is provided (`rhizo_module.py`, and `rhizo-mod`, a
static command for shells and other languages) so that agents send JSON
lines and do not have to encode control-protocol frames.

```text
agent ──add{module:"numpy", label:"np"}──► kernel (its own endpoint)
        kernel: whitelist? budget? egress? approval needed?
            ├─ allowed, nothing sensitive ──────────────► spawn
            └─ sensitive ──approval{cell, module, egress}──► approver
                                (parent's /run/rhizo/approvals, or the host)
                 approver ──approve | deny──► kernel ──► spawn | refuse
agent ◄──added{label:"np", limits, egress} + /run/rhizo/chan/np, cell/np
```

The kernel decides everything that can be decided mechanically:

- **Whitelist.** Is the module named in the agent's policy, with a
  matching version? If not, the request is refused with `EACCES`.
- **Catalogue.** Does the kernel's module table (D4) hold a module of that
  name and version that is signed, or explicitly allowed as unsigned by
  the host? If not, `ENOENT`.
- **Budget.** Do the module's minimum limits fit in what is left of the
  agent's module budget? If not, `EDQUOT`.
- **Egress.** The child's egress is the intersection of three things: the
  egress the manifest asks for, what the whitelist entry grants, and the
  agent's own egress. If the manifest asks for more than the agent has,
  the request is refused: no approval can widen a policy below the host
  (H-D7).

**The request** (task 1.2) names the module, a version prefix in whole
parts (empty: any), the label and the limits asked for. The whitelist
check passes when an entry names the module with a version prefix that
the one asked for extends, or that extends it. Of the loaded modules of
that name at a version the request allows and an entry matches, the one
loaded last is copied. Its limits are the ones asked for, raised to the
manifest's minimum in each part, and an entry's caps bound them
(`EDQUOT`). The requester's end of the channel is put at `chan/<label>`,
not passed in the reply, and a label in use at `chan/` or `cell/` is
refused with `EEXIST`. Until approvals exist (task 1.3), an add that
needs one is refused with `EACCES`.

**Approval.** Approval is needed when the entry is marked `ask`, or when
the child would get any egress at all and the entry does not say
`egress = "granted"`. The kernel then sends an approval request to the
approver named by the policy, and the agent's request waits until the
answer comes. The approver is one of:

- `parent`: an `approvals` channel in the parent's `/run/rhizo/`, created
  by the kernel when the parent asked to approve for its children;
- `host`: a control-protocol event, handled with `rhizo approvals`,
  `rhizo approve ID` and `rhizo deny ID`.

**A root agent's sensitive modules always go to the operator.** A root
has no parent, and an operator decides what a top-level agent can grow
into. For a root:

- the approver is always `host`;
- `egress = "granted"` does not waive approval;
- no policy can make a sensitive add automatic.

For a non-root cell, the approver is whatever its policy says. A parent
can only name itself or `host`, and the parent's own policy may say
`approver = "host"` for its whole subtree, which children cannot undo.
Every approval and denial is an audit record (H-D18), with who answered.

Pending requests are bounded: one per cell. A pending request is
refused after a deadline, 10 minutes by default. The answer is delivered
to the agent as `added` or `refused{reason}`.

**Approvals in the kernel** (task 1.3, first step; the control frames
and `rhizo approve` follow in the second):

- A parent asks for its children's approval requests with an
  `approvals` request on its kernel endpoint (the `spawn` right: it
  approves for the children it makes). The kernel puts the receiving end
  of a new channel at `/run/rhizo/approvals` and keeps the other; a second
  request while it has one is refused with `EEXIST`. The channel does
  not outlive a suspend: the parent asks again after its resume, and a
  copy's end reads as reset.
- Each approval request is one frame on that channel (`Approval`, kind
  `0x30`, of the cell protocol): its number as the frame's identifier,
  the requester's number as the parent sees it, the label, the module
  and version it would get, and the module child's egress. The parent
  answers with an `answer` request on its kernel endpoint (`spawn`
  right): the number and approve or deny; `ENOENT` for a number that
  waits for no answer from it.
- The agent's `add` gets no reply while it waits. A second `add` from
  the same cell meanwhile is refused with `EBUSY`. An approved add is
  checked again in full and made, or refused as any add; a denied one is
  refused with `EACCES`, one past its deadline with `ETIMEDOUT`, and one
  whose requester is suspended or whose approver ends or is suspended
  with `ECANCELED`. A policy naming the parent as approver, under a
  parent with no `approvals` channel yet, has its sensitive adds wait
  all the same (the spec has them wait for the approver, with no
  exception): the parent is sent them, in the order they came, when it
  asks for its channel, and one it never asks for is refused at its
  deadline. (Refusing them with `EACCES`, as first written here,
  contradicted the spec.) A request that does not fit on the channel
  then is refused with `EAGAIN`.
- Adds for the operator wait in the kernel's list of approvals, which
  the host reads and answers; deadlines are looked at by the boot CPU
  when it polls the network card (every millisecond at most) or before
  it idles, so no path a cell runs pays for them. A deadline is the time
  of asking plus the current wait, so a shorter wait applies to the adds
  already waiting too.

**Approvals from the host** (task 1.3, second step): control protocol
version 5. The host speaks 5 and 4, and no longer 3 (spec
`control-plane`, protocol versions on both sides: the current version and
the one before).

- The event the host gets for an add waiting for the operator is an
  audit record, `approval-asked`, sent unasked as every record is; the
  log keeps it, and `rhizo approvals` asks for the list (`approvals`,
  kind `0x1a`: each waiting add's number, the requester by the host's
  identifier, its label, module, version and egress).
- `rhizo approve N` and `deny N` send `answer` (kind `0x1b`: the number
  and approve or deny). A number that waits for no answer from the
  operator is refused (`invalid`). Neither request is for a client
  scoped to a subtree.
- Every outcome is an audit record of the requester: `approved` (and
  whether the add was then made), `approval-refused` (denied, past its
  deadline, or cancelled), each naming the approver (the operator or
  its parent), for adds the parent answers too.
- Version 5 also gives `reparent` to a root the exclusive CPU set of
  design D17 of `add-cell-hierarchy` (`rhizo reparent N --to root --cpus
  2-3`), which waited for a protocol version with the field.
- The cell protocol's frames carry the same version byte.
- **Version 5 stays open to additions only while this change is not
  archived** (task 1.3a). Each addition is optional and leaves the bytes
  of what version 5 already encoded unchanged, so a frame without it is
  the frame it was, and a reader from before it refuses a frame with it
  as malformed (a checked error, never a misreading). The change's
  archive freezes version 5: any later wire change takes a new version.
  Additions so far: the `delegate` section of `add` (D3a), encoded last
  and only when present; the audit kind `delegated` (29); and in a
  `list`, which cells are module children and their module policies,
  under body tag 8, written only when some cell is one or holds one (a
  list without them keeps tag 4 and its bytes, and version 4 never
  writes tag 8: it drops what it cannot say).

The agent's own requests go to the kernel, not to its parent, so the
fast, common path involves no other cell. The parent or the host is
involved only for approvals, as the user asked ("a channel to its parent
or the host").

Alternatives:

- **The parent as broker for every request**, holding template handles
  and spawning itself. Rejected for the agent's own requests: every
  capability would wake another cell, and an agent at the root has no
  parent to ask. It is, however, the default for a module child's
  requests (D3a): there the agent's judgement is the point.
- **A new system call.** Rejected for the reasons given in H-D10.

## D3. Whitelist and budget format

The module policy is part of the cell's state: it goes into snapshots and
forks, and a child of the cell holds at most a subset of it. The host
gives it as TOML (`rhizo run --modules agent.toml`), and a parent gives it
in a `spawn` request in the same structure, encoded:

```toml
# Budget for all modules together, carved from the agent's own limits
# when the agent is created (H-D4): reserved for modules, given back
# when they end.
[budget]
children = 4          # modules alive at once
memory   = "768M"
cpu      = "10m"      # CPU time over the agent's life
sockets  = 16

approver = "parent"   # or "host"; always "host" for a root (D2)

[[allow]]
module  = "python"
version = "3.13"      # a prefix of the module's version
[[allow]]
module  = "numpy"
version = "2"
memory  = "256M"      # cap for this module, within the budget
[[allow]]
module  = "requests"
ask     = true        # every add needs approval
[[allow]]
module  = "pip-tools"
egress  = "granted"   # may get egress within the agent's, no approval
```

A module added from these entries gets an empty policy unless the add
request delegates one (D3a).

**Rules.**

- `budget` is carved out of the agent's limits when the agent is created.
  An agent with 1 GiB and a 768 MiB module budget has 256 MiB left for its
  own pages and files.
- A version prefix counts whole dot-separated parts: `3.1` allows `3.1`
  and `3.1.4`, not `3.13`; an entry without a version allows any. (Added
  with task 1.1: a prefix of bytes would let `3.1` allow `3.13`.)
- An entry's limits are caps inside the budget. The manifest's minimum
  limits must fit them, or the add is refused.
- **Order and intersection** (task 1.1). A policy is within another when
  its budget is no larger in every part, its approver is the host if the
  other's is, and each of its entries is within one of the other's: the
  same module, a version prefix that extends the other's, caps no
  higher, `ask` kept, and `egress = "granted"` or `unsigned = true` only
  where the other has them. The intersection of two policies takes the
  smaller budget, the host as approver if either has it, and the meet of
  every pair of entries for one module whose versions extend one
  another; it is within both, and holds every policy within both. The
  empty policy (no entries, a zero budget, the host as approver) is
  within every policy. A policy holds at most 64 entries (`EINVAL`).
- The child's egress is always at most the agent's. `egress = "granted"`
  only waives the approval. It cannot widen anything.
- **Adding `requests` grants no internet access.** The `requests` module
  child gets egress only if the tree's egress policy allows it, and then
  only after approval. An agent with egress `model` that adds `requests`
  gets a child whose connections outside the model endpoint fail with
  `EACCES`.
- A child cell's policy (made by the agent with `spawn`, or by the host
  under the agent) is within the parent's (entries, approver, and a
  budget no larger), and its budget is carved from the child's own
  limits, which come from the parent's free budget. (Amended with task
  1.2: an ordinary child is carved from the parent's free budget, not its
  module budget, so that only module children draw on the module budget;
  the bound on the child is the same.)
- **In the tree** (task 1.2). A cell's module budget is reserved from its
  limits whole while it holds the policy, and a module child's limits
  come from what is left of it, never from the rest of the agent's
  limits. A module child, and every cell below one, always cascades when
  its parent ends, and no cell moves or promotes it: a promotion takes the
  promoted cell's reservation out of every ancestor's limits, and through
  a module child it would leave the agent's limits smaller than the
  module budget they hold. The host may move a module child, which then is
  one no more. Only the host sets a cell's policy after it is made.
- In a snapshot or a fork the policy travels with the cell. A snapshot
  loaded from bytes gets its policy intersected with what its new parent
  allows (H-D13).

## D3a. What a module child gets: nothing by default

A module child (Data analysis, Coding tools, Browser, Documents, an MCP
tool cell) runs code a model wrote. It is the least trusted cell of the
tree, so by default it gets:

- an **empty module policy**: no entries and a budget of zero;
- a kernel endpoint with the `modules` right only, and **no `spawn`
  right**: every `add` it sends fails the whitelist check with `EACCES`,
  and the refusal is an audit record (H-D18). Every add refused with
  `EACCES`, past a policy's whitelist or its egress, is one: a `tree`
  denial of the requester naming the module, version and label, folded
  as other denials are (task 1.3a).

**When a module needs another capability, it asks its agent**, over the
channel that already joins them, in whatever words its interface uses.
The agent decides. If it agrees, it adds the module itself, as **another
child of its own**: a sibling of the requester, carved from the agent's
own module budget. It may then pass the requester **its endpoint of the
channel to the new sibling** (`chan/<sibling>`, which the add made) over
the channel joining them, with `SCM_RIGHTS` (H-D9): the requester gets one
channel to its sibling and no handle on it, so it cannot observe, feed or
control it, nor open further channels to it. The channel an add makes
carries handles both ways (`carry` on both ends) for this.

Not chosen: passing a **cell handle** derived with the `message` right
only, as first written here. Handles move as `SCM_RIGHTS` only as channel
endpoints today; a cell handle has no descriptor to send, so this would
take a new descriptor kind in the ABI. It is left for a later change, if
a module ever needs to open several channels to a sibling.

```text
default: the module asks its agent      opt-in: the agent delegates
agent                                   agent
├── browser ─ "need documents" ─► agent └── coder   (delegated: python,
│      ◄─ chan/docs, by SCM_RIGHTS                   numpy; 2 children)
└── docs     (added by the agent)           ├── python   (grandchild)
                                            └── numpy    (grandchild)
```

Why this default:

- the agent understands the whole task, and a module sees only its part;
- modules run model-generated code, so they should not decide on their
  own which further capabilities to create;
- budgets do not fragment: one module budget, held by the agent;
- the tree stays flat, and an operator reading `rhizo ps --tree` or the
  audit log sees every capability as a direct child of the agent that
  chose it.

**Opt-in delegation.** An `add` request may carry a `delegate` section, in
the policy structure of D3: entries and a budget. The policy of a root
agent is the operator's delegation to it; an agent delegates to a module
in the same way. The kernel checks, at every level:

- **entries**: each delegated entry matches one of the delegator's, with a
  version prefix at least as long, caps no higher, `ask` kept, and
  `egress = "granted"` only where the delegator's entry has it;
- **budget**: the slice is carved from what is left of the delegator's
  module budget, on top of the module's own limits, and given back when
  the module ends;
- **egress**: the module's grandchildren get at most the module's egress,
  which is at most the delegator's (D2);
- **approval**: sensitive adds of the module go to its approver, which is
  the delegator or the host; if the delegator's approver is the host, it
  stays the host, and a root's sensitive modules always go to the
  operator (D2);
- **depth**: the tree depth limit of 16 (H-D19) applies, with `EMLINK`.

A request past any of these is refused with its reason (`EACCES` for
entries and egress, `EDQUOT` for the budget) and nothing is made.

How the kernel checks it (task 1.3a, second step):

- On the wire, `delegate` is a module policy (budget, approver, entries
  with their caps and `ask`, `egress = "granted"` and `unsigned` bits)
  after the add's limits, present only when the add delegates.
- The module child's limits are its own (the add's, at least the
  manifest's least limits) with the slice on top, its children as
  descendants; the slice is the budget of its policy, which the tree
  reserves from those limits whole, as for any cell holding a policy
  (D3). An entry's caps bound the module's own limits, not the slice it
  is delegated.
- The budget is checked before the entries: a slice past what is left
  is `EDQUOT` even when it is also past the delegator's whole budget,
  which would also make the policy not within the delegator's. The tree
  checks room before the policy order for every child for the same
  reason.
- Both are checked before an add waits for approval, so a delegation
  that cannot be made is refused at once, not after its approver agrees.
- A delegation made is an audit record of the delegator, `delegated`,
  naming the module, version and label, the slice (children, memory,
  sockets), the approver and the entries; a delegation refused with
  `EACCES` is a `tree` denial like any other add refused so. A
delegation grants no `spawn` right: the module can add only modules,
which become the agent's grandchildren under the same rules.

Delegation is explicit and visible: the audit record of the add carries
the delegated entries and budget, and `rhizo ps --tree` marks a module
holding a delegated policy with its entries and budget, on a row below
the module (`delegated modules python 3, numpy; 2 children, mem 8M, 4
sockets, approver parent`); any other cell holding a policy shows it
there unmarked. It is meant for
orchestrator-style agents that hand a sub-task, with its own budget, to a
module that plans on its own.

Alternatives:

- **Modules inherit the agent's whitelist by default.** Rejected: the
  least trusted cell would decide what to create, budgets would split
  across the tree without the agent knowing, and the tree would grow deep.
- **Modules ask the kernel, and the agent approves each add.** Rejected
  as the default: grandchildren would still deepen the tree and fragment
  the budget, and the agent would approve requests without having chosen
  the capability. With delegation the same thing is available when
  wanted.

## D4. The catalogue, the kernel's module table and signing

**Module files.** A module file is a snapshot file of `snapshots-on-disk`
(a template's exported snapshot with its CRC-32C) followed by a manifest,
with a detached signature next to it:

```text
numpy-2.1.3-py313-aarch64.rzmod       snapshot bytes || manifest || u32 manifest length
numpy-2.1.3-py313-aarch64.rzmod.minisig
```

The manifest (TOML, stored canonically: keys sorted, no comments) holds:

- `name`, `version` and `arch`;
- `base`, the name, version and BLAKE2b-512 digest of the base module's
  file;
- `interface` and `entry` (the program the child runs);
- `egress_request`, `min_limits` and `files_for` (for file-only modules);
- `lockfile_digest` and `tree_digest` (D5);
- `builder`, with the builder template's digest and the build's time.

**Signatures** use the minisign format: Ed25519 over the BLAKE2b-512 of the
whole file. Its trusted comment repeats `name@version` and the digest of
the base. (Task 2.1, decided by the coordinator: the trusted comment is
`name@version`, then `base:<digest>` when there is a base, words after
it left for D4a's signing time. The canonical TOML has string and
unsigned integer values only, top-level keys then tables, each sorted,
one blank line before a table. Key identifiers are minisign's key
numbers as 16 hexadecimal digits, digests 128.) Operators can therefore sign and check modules with the
`minisign` tool itself, and `rhizo` only has to verify.

**Keys stay on the host. Cells never hold keys, and neither does the
kernel.**

- The operator's secret key lives where they keep it: a minisign key file
  protected by a passphrase, or a hardware token through a signing
  command `rhizo` runs (D4a).
- `rhizo` holds only public keys (`trust/keys/*.pub`) and a signed
  revocation list (`trust/revoked.toml`), described in D4a.
- `rhizo module load FILE` verifies the signature against a trusted key,
  checks the revocation list, checks that the base module (if any) is
  already loaded with the digest the manifest names, and only then sends
  the bytes to the kernel (`load` as a template, protocol version 4), with
  the manifest's name, version and digest.
- The kernel registers the template in its **module table**. It still
  validates the bytes as untrusted (`Snapshot::from_bytes`): a signature
  says who approved a module, not that it is harmless.
- The kernel trusts the host's verification (the host is trusted, H-D0).
  Doing Ed25519 in the kernel would add a dependency and a surface for no
  gain against a trusted host.
- `--unsigned` (for development) loads a module marked unsigned. Only
  whitelist entries with `unsigned = true` match it, and `rhizo ps`
  shows it.

**How the host speaks to the module table** (task 2.2). Control protocol
version 6 gains three requests, added in place as version 6 is not yet
released: `load module` (a template the host loaded, with the module's
name, version, digest, whether it is unsigned, its egress request and
its minimum limits; replies nothing), `modules` (the table: name,
version, digest, unsigned, template and live children, by the host's
identifiers) and `unload module` (name and version, with `kill` ending
its children; replies the cells it ended). Unloading drops the module's
template too when no other module uses it. A client scoped to a subtree
is refused all three. Audit records `module-loaded` (30) and
`module-unloaded` (31) record them; `rhizo module check` reads and
reports only, and records nothing.

Decided by the coordinator, replacing a fourth request (`set modules`)
of the approved plan: a root agent's module policy travels at the end
of version 6's `run` payload, written only when present, and is given
before the cell first runs. A policy set by a later request would race
the agent's first add. A version-5 encoder refuses a `run` carrying one
(`Error::Version`), as it does accelerator handles.

The manifest's keys `rhizo module load` reads: `egress_request`, a string
in `--egress` syntax (no `model`; none when absent), and `min_limits`, a
table of `memory` (bytes, or a size such as `"4M"`), `cpu` (nanoseconds,
or a time such as `"2s"`), `sockets` and `cells`. Children the kernel
makes of a module enter the control kernel's table of cells when the
host next lists cells, approvals or modules, so `rhizo ps`, `rhizo
approvals` and `rhizo module list` name them. `rhizo module list` marks
unsigned modules, and `rhizo ps --tree` marks unsigned entries of a
policy.

**Delta files.** A sub-template's file can refer to its base instead of
repeating it. A page record "same as base page N" (a new record kind,
snapshot format version 16: version 14 shipped the module policy alone,
and version 16 was decided by the coordinator) is honoured only when the
base named by digest is loaded. The loaded sub-template then maps the
base's frames copy-on-write: one copy of CPython for every Python module
in memory and on disk. A file with such records loaded without its base
is refused, and the records are honoured only against a published base
(H-D21).

How version 16 holds them (task 2.3, decided by the coordinator):

- A page record's first reserved byte, its kind, is 2 for a base page
  record: "the same as the base's page at this address, of this size",
  with offset 0 and no data. The page `N` of the base is named by its
  address, which is unique among its pages: in the kernel the base is a
  template's page table, whose pages are found by address, so an index
  would need the base's records kept as well.
- The tree section's last fixed byte, written as zero before, is 1 when
  the BLAKE2b-512 digest of the base module's file (64 bytes) ends the
  section. The kernel matches it against the digests the host gave with
  each loaded module (the host computed them, H-D0); it hashes nothing.
- A version-15 file has zeros in both places, so the upgrade step from 15
  changes only the version, as the steps from 12, 13 and 14 do.
- Decoding a delta needs its base: `Snapshot::from_bytes_on` asks for the
  loaded module whose file has the base digest, published (module
  templates are published when loaded), and refuses the file (`NoBase`)
  without it. Each base page record then refers to the base template's
  frame at its address, shared once more, as a snapshot that refers to
  frames does inside the kernel; where the base maps that address
  otherwise (a 2 MiB page restored as small ones), the page is copied
  from the base instead. The decoded snapshot names no base: it restores
  what the full file restores, and its export stands alone.
- The host makes delta files (`rhizo_snapshot::delta`): every page of the
  full file that its base has at the same address, of the same size and
  with the same contents, becomes a base page record.

Module templates are held by the host's table and pinned. Copies in many
domains therefore never become sole owners of a shared frame (H-D12,
item 12), and the time to add a module does not depend on other domains.

Alternatives:

- **Signatures checked in the kernel.** Rejected for now: the host is
  trusted and already verifies.
- **Sigstore or GPG.** Rejected: sigstore needs network access and an
  identity provider, which offline laptops and air-gapped servers do not
  have. GPG is a large tool and a complex format. Minisign is small,
  Ed25519, and has an existing command-line tool.
- **Our own signature format.** Rejected: there is no reason to invent
  one when minisign fits.

## D4a. Key management

**Where things live.**

| What | Where | Who can write |
|---|---|---|
| Secret signing keys | Outside `rhizo` entirely. The default is a minisign secret key encrypted with a passphrase (scrypt, minisign's format) in `~/.config/rhizo/signing/<key-id>.key`, mode 0600, on the operator's machine, not on the servers that run VMs. Production can use a signing command instead (`signer = "cmd ..."` in `~/.config/rhizo/signing.toml`): an HSM, a cloud KMS or a hardware token, given the file's BLAKE2b-512 and returning the signature, so the key never exists as a file | The operator |
| Trusted public keys | `$RHIZO_TRUST/keys/<key-id>.pub` (`/etc/rhizo/trust` in a system install, `~/.rhizo/trust` otherwise), each with a sidecar `<key-id>.toml`: purpose (`modules` or `revocation`), `not_before`, `not_after`, owner | Root or the operator. `rhizo` refuses to use a trust directory or file that is group- or world-writable, or owned by another user, as ssh does |
| Revocation list | `$RHIZO_TRUST/revoked.toml`, with its signature `revoked.toml.minisig` | Written by `rhizo keys revoke`, signed by a key whose purpose is `revocation` |

No cell, no kernel and no builder ever sees a secret key or the signing
command.

**Generation.** `rhizo keys generate --purpose modules|revocation`
creates a minisign key pair. The secret key is written encrypted (it asks
for a passphrase twice) and the public key goes into the trust directory
with its sidecar. A production deployment keeps two kinds of key:

- one or more **module keys**, used often;
- one **revocation key**, kept offline and used only to sign revocation
  lists, so that a stolen module key can be revoked by a key the thief
  does not hold.

**Rotation.** `rhizo keys rotate OLD`:

1. generates a new module key and trusts it;
2. re-signs every catalogue file signed by `OLD` with the new key
   (`rhizo module resign`; the files themselves do not change);
3. sets `OLD`'s `not_after` to the end of a grace period (30 days by
   default).

A signature counts only if its key is trusted and the signature's
trusted comment carries a signing time within the key's validity. After
the grace period, files still signed only by `OLD` are refused, and
`rhizo module check` lists them in advance.

**Revocation.** `rhizo keys revoke` adds key identifiers (a stolen key)
or file digests (a bad module) to the list, with a reason and a date. It
increases the list's sequence number and signs the list with the
revocation key. Then:

- `rhizo` refuses a list whose signature does not verify, or whose
  sequence number is lower than the last one it saw (kept in
  `$RHIZO_STATE`), so an attacker cannot roll back to an older list;
- a revocation takes effect at once for new loads;
- `rhizo module check` reports modules already loaded in a running VM
  that are now revoked;
- `rhizo module unload NAME [--kill]` drops one from the kernel's table
  (no new adds) and optionally kills its running copies;
- every step is an audit record (H-D18).

**Several hosts.** The trust directory and the revocation list are plain
files. Configuration management distributes them. The signature and the
sequence number of the list make a stale or forged copy detectable.

**Loss of every module key.** Generate a new key, trust it, and rebuild or
re-sign the catalogue from the reviewed builds (the build records keep
the lockfile and the tree digest, D5). The revocation key revokes the
lost one.

**Task 2.1a, decided by the coordinator.**

- Times are seconds since 1970. A sidecar holds `purpose`, `owner`,
  `not_before` and, when the key's validity ends, `not_after`, in the
  canonical TOML of D4; a key without its sidecar is refused. A
  signature's trusted comment carries its signing time as the word
  `timestamp:<seconds>`. It counts only if its key's purpose is the one
  needed (`modules` for module files, `revocation` for the list), its
  signing time is within the key's validity, and that validity has not
  ended at the time of the check: so after a rotation's grace period, the
  old key's files are refused whenever they were signed.
- The revocation list holds `sequence` at the top, then its `[key.<id>]`
  and `[digest.<digest>]` tables, each with `date` and `reason`. Its
  signature's trusted comment is `revoked.toml` and the signing time.
  The last sequence number seen is kept in `$RHIZO_STATE/trust-sequence`;
  a removed list counts as sequence 0, so it is refused like an older one.
- The permission checks apply to the trust directory, `keys/`, and every
  file `rhizo` reads in it (owner this user or root, no write for its
  group or others), and to secret key files, which only their owner may
  read.
- The secret key file is minisign's own encrypted format (algorithm
  `Ed`, scrypt `Sc` with minisign's limits, checksum `B2`), so the
  `minisign` tool signs with a key `rhizo keys generate` made. A
  passphrase is read from the terminal without echo, or as a line of the
  standard input when that is not a terminal.
- The signing command is run as `sh -c "<signer>" rhizo-sign <key-id>`,
  once per Ed25519 signature a minisign signature needs (the file's
  BLAKE2b-512, then the signature followed by the trusted comment), with
  the message on its standard input; it prints the signature as 128
  hexadecimal digits. `rhizo` checks each signature against the trusted
  public key before writing it.
- The catalogue `rotate` re-signs is `$RHIZO_CATALOGUE`, else
  `~/.rhizo/catalogue`: `*.rzmod` files and their `.minisig`. A file
  signed by the old key whose signature no longer counts (revoked, say)
  is left as it is and reported. Only module keys rotate; a revocation key
  is replaced by generating another and revoking the old one.
- Audit records of revocations come with `rhizo module check` and
  `unload` (2.2), which act on a running VM and its log; `keys` itself
  works on host files only.

**New host dependencies** (in `cli` only, never in the kernel):

- `ed25519-dalek` (BSD-3-Clause), to verify signatures;
- `blake2` (MIT or Apache-2.0), for the prehash;
- `scrypt` (MIT or Apache-2.0, RustCrypto, with `salsa20`, `pbkdf2` and
  `hmac` of the same project), to encrypt and decrypt secret key files
  as minisign does (task 2.1a). Writing scrypt by hand would be more code
  to review than the crate, which is the reference implementation in
  Rust; it is used without its default features.

Both are permissive and checked by `cargo deny`. `unicode-ident` (Unicode-3.0, permissive and
OSI-approved) comes with them only at build time, through the proc-macro
`curve25519-dalek-derive` that `curve25519-dalek` uses on x86_64 whatever
its features (only a `--cfg` of its own avoids it); `deny.toml` allows the
licence, decided by the coordinator. It is never in the kernel.

## D5. The builder cell, the only way into the catalogue

An agent may `pip install` inside its own cell if its egress allows the
package index. What it installs is private: copy-on-write in its own
files, gone when its tree ends, and never shared across domains or put in
the catalogue. To become a module for everyone, a package set goes through
a **builder cell**:

- **What it is.** A root cell in a domain of its own, started by the host
  with `rhizo module build` from the static CPython cell and its installer
  (decided by the coordinator for task 3.2; it was to be a copy of a
  builder template, the base module plus pip and the build tools). It has
  no handles, no channels and no views from agents. Its only input is the
  build request (a lockfile), which the host writes into its files.
- **Egress: the package proxy only.** That is the host-defined rule set
  `index`, whose only entry is the address and port of Rhizo's package
  proxy (D5a) as the guest sees it, carved out of the deny floor (H-D7).
  The builder never reaches PyPI's real addresses, which are CDN addresses
  shared with unrelated sites. Its ceiling equals its egress.
- **Input: a lockfile with pinned versions and hashes**
  (`pip install --require-hashes --only-binary :all: --no-deps -r
  lock.txt`), as `xtask` already pins numpy's wheel by SHA-256
  (`add-pip-packages`). Source distributions are refused, with an error
  naming the project (decided by the coordinator for task 3.2): building
  them needs a build backend and often a compiler, which the static
  CPython cell does not have. They wait for a builder with a toolchain,
  in a later change.
- **Reproducibility.** The build fixes `SOURCE_DATE_EPOCH`, sets
  `PYTHONHASHSEED=0` and compiles with `compileall --invalidation-mode
  unchecked-hash`. The **installed tree's digest** (`tree_digest`: the
  BLAKE2b of the sorted paths, modes and contents) is recorded. `rhizo
  module build --twice` runs two independent builders and refuses to go
  on unless their tree digests are equal.
  - The frozen memory is not byte-reproducible (random seeds, `getrandom`
    and `AT_RANDOM` differ by design, spec `isolation`), so what is
    reproduced and attested is the file tree. The warm-up that produces
    the memory is a script named in the manifest and run from that tree.
- **No secret in the template.** The build token is the only secret a
  builder holds, and the proxy kills it when the install ends, before the
  warm-up and the freeze, so the template holds only a dead token. The
  builder connected through the network card, so its template can be
  published only with an attestation (H-D22): signing after the
  operator's review is that attestation, recorded in the audit log.
- **Freeze, review, sign.** Once it has installed and warmed up, the
  builder freezes itself as a template (`rhizo freeze`) and the host saves
  it (`rhizo save`, which needs no egress). `rhizo module review` then
  shows the operator:
  - the manifest;
  - the packages and their versions and hashes, from the lockfile;
  - the size;
  - the egress the module requests;
  - the difference from the base's file tree.

  After `rhizo module approve`, the host signs (D4) and copies the file to
  the catalogue directory. The builder's domain is killed. The builder
  never sees a key, and nothing in the catalogue is signed without an
  operator's approval.
- **An agent asks for a new module** by writing a lockfile. It cannot
  start a builder. Its request reaches the operator as data
  (`rhizo module request` shows it). Only the operator turns it into a
  build. (Task 3.2b, decided by the coordinator: a message on the cell's
  kernel endpoint carrying the lockfile, at most 16 KiB, one pending per
  cell and audited; the kernel keeps them and a `module requests` control
  request, an optional field of protocol version 6 in place that version
  5 refuses, lists them.)

Alternative: let agents publish what they installed. Rejected: that is
exactly the path by which an agent's tree could put code in front of every
other agent.

**How the host marks a builder (decided by the coordinator for task 3.1).**
Control protocol version 6 gains two optional fields, in place, each
written only when set, so a request without them has the bytes it had;
`encode_as(PREVIOUS)` refuses them (`Error::Version`):

- a `builder` flag at the end of `run`, after the module policy: the root
  it starts is a builder;
- `index` rules at the end of `floor`: the package proxy's address and
  port as the guest sees it, carved out of the floor for builders only.

The kernel keeps the builder networks in `rhizo-net`, whose `allows()`
lets the `index` rules through the floor only for them; every other
cell's floor keeps the proxy denied. The flag is not kept in snapshots: a
frozen builder, its template and every copy of it are ordinary cells, so
a module built by a builder never reaches the proxy.

**Task 3.1, as built.**

- **The builder template is the static CPython cell started with `rhizo run python --builder`.** It has no pip and no `zipfile`, so the install is `cells/python/rhizo_build.py`. That script does for wheels what `pip install --require-hashes --only-binary :all: --no-deps -r /build/lock.txt` does, and no more:
  - It reads each pinned project's PEP 691 page from the proxy.
  - It takes the first wheel whose SHA-256 the lockfile pins, downloads it and checks the hash itself.
  - It unpacks the wheel's stored and deflated entries into `site-packages`, refusing names that leave the tree.
  - A missing pin, a hash that differs or such a name fails the whole build (`FAIL <why>`, exit 1).
- **Two checks of every hash.** The builder checks hashes even though the proxy already does: a wheel reaches `site-packages` only if both the proxy and the builder agree with the lockfile.
- **Tree digest.** After the install the script prints `tree <digest>`, which is `tree_digest` as defined above: BLAKE2b-256 over the files sorted by path, each as path, NUL, octal mode, NUL, 8-byte little-endian length and contents. It then prints `ready` and waits to be frozen.
- **What waits for 3.2.** Source distributions and the reproducibility settings (`SOURCE_DATE_EPOCH`, `PYTHONHASHSEED`, `compileall`) come with `rhizo module build`, which runs the builder twice.
- **The proxy reaches the kernel through `rhizo up --index HOST:PORT`.** The host computes the guest's view of that address as for `--model`, sends it as the floor's `index` rules and keeps it in its state. `rhizo run --builder` then gives the root exactly those rules as its egress (so its ceiling). It refuses `--parent`, `--egress`, `--ceiling`, `--llm`, `--accel` and `--modules`, and the kernel refuses the same combinations.
- **The `control` step checks it on both architectures, against `rhizo proxy --offline` with a wheel it seeds in the proxy's cache:**
  - `agents_cannot_reach_the_proxy`: a cell allowed everywhere is denied the proxy.
  - `builder_is_confined`: a builder reaches the proxy and nothing else, not even the model endpoint.
  - With CPython (`builder_refuses_a_bad_hash`): a builder installs the wheel, prints its tree's digest and is frozen into a template. After the cached file is replaced, the next builder fails with `FAIL rhizo-demo: hash mismatch`.

**How `rhizo module build`, `review` and `approve` work (decided by the
coordinator for task 3.2).**

- **A full module file.** The builder starts from the `cpython` image, not
  from a loaded base module, so what `module build` writes is a full
  snapshot with no `base` table. Delta files of built modules (D4, made on
  the host with `rhizo_snapshot::delta`) are later work, beside task
  5.1's size metrics; review's "difference from the base's file tree" is
  meanwhile the list of installed files.
- **The proxy runs inside `module build`.** It listens on the address
  `rhizo up --index` named, and `module build` refuses, saying so, if
  that port is taken (by a standalone `rhizo proxy`, which stays for
  manual use). Each builder gets its own token, which the host ends once
  the builder prints `ready`, before the freeze.
- **`rhizo module build LOCK --name N --version V [--twice] [--import
  M,...] [--out DIR]`**:
  - writes the lockfile into the builder's files (`/build/lock.txt`) and
    starts it with `SOURCE_DATE_EPOCH` fixed and `PYTHONHASHSEED=0`;
  - the installer compiles what it installed with `py_compile` in
    `unchecked-hash` mode, so the `.pyc` files depend on the sources
    alone and the tree digest covers them;
  - after the install it imports the modules `--import` names (the
    warm-up, recorded in the manifest as `warm_up`), then prints `ready`;
  - with `--twice` it runs two independent builders, each in a domain of
    its own with its own token, and refuses to go on when their tree
    digests differ;
  - it freezes the first builder, saves it and kills every builder's
    domain;
  - it writes the unsigned `N-V.rzmod` into `DIR` (default: the current
    directory), whose manifest holds `name`, `version`, `arch`,
    `egress_request = "none"`, `lockfile_digest`, `tree_digest`,
    `warm_up` and `builds` (1, or 2 with `--twice`).
- **`rhizo module review FILE`** shows the manifest, the pinned packages
  with their versions and hashes (from the lockfile kept in the module's
  files), the file's size, the egress it requests and the files installed
  under `site-packages`, read on the host from the snapshot's files.
- **`rhizo module approve FILE`** signs the file with the operator's
  module key (D4a: the key file or the signing command) and copies it and
  its `.minisig` into the catalogue directory; `rhizo module load` then
  accepts it. Both are audit records.

**`module build`, as built** (`cli/src/build.rs`, `cells/python/rhizo_build.py`):

- **The warm-up is the module server's.** After `ready` the installer asks the index for its token's root page until it gets `403`, so its token is dead before anything else runs. Then it serves `repl:python` as `rhizo_module.py` does: it imports the `--import` modules, prints `warm` and is frozen there. A copy of the module is therefore a `repl:python` module (`interface = "repl:python"` in the manifest). `rhizo_module.py` joins the static CPython cell's scripts; the standard library modules it imports were already packed.
- **Pure-Python wheels only, in practice.** The static cell cannot load extension modules (no `dlopen`), so a wheel with one installs, but its import at the warm-up fails the build.
- **The proxy's cache and log stay in the VM's state** (`<state>/proxy`, design D5a) after `rhizo down`, beside the audit log.
- **`--twice` runs the builders one after the other.** The first is frozen as soon as it prints `warm`, the second is compared and killed; a difference writes nothing.

**`module review` and `approve`, as built** (`cli/src/review.rs`):

- **Review reads the snapshot on the host.** It decodes the module's snapshot with `rhizo-snapshot` and walks its files with `rhizo-fs`, the kernel's own code (two more workspace crates under `rhizo-cli`). It prints the manifest, the file's size and digest, the egress it requests, the lockfile from `/build/lock.txt`, and every file under `site-packages` with its size. A lockfile whose digest is not the manifest's `lockfile_digest` fails the review.
- **Approve reviews first.** Then it signs with trusted comment `name@version timestamp:now` (with `base:<digest>` when the manifest has a base), checks the signature as `module load` does, and copies the file and its `.minisig` into the catalogue. It adds a `module-approved` host record (name, version, digest, key) to the audit log. The key is the one `--key` names, or else the only module key trusted, chosen as `module resign` chooses it.

**`module request`, as built** (task 3.2b):

- **On the kernel endpoint.** `lockfile` (kind `0x2a`) carries the lockfile's bytes and needs the `modules` right. The kernel replies the request's number (shared with approval numbers) and keeps it with the approvals state in `kernel/src/cell/modules.rs`, its bytes charged to the cell's memory. It is refused with `EINVAL` (empty), `EMSGSIZE` (past `LOCKFILE_MAX`, 16 KiB) or `EBUSY` (one kept already). Each one kept is a `module-requested` audit record (kind 32) with its number and size. Ending or suspending the cell drops it, as it cancels the cell's waiting add, so no snapshot holds one.
- **Taken by the host.** The control request `module requests` (kind `0x21`, version 6 only: `encode_as(5)` is `Error::Version`, and a version-5 reader refuses the reply's tag 11) replies the kept lockfiles with their numbers and askers, by the host's identifiers. The kernel then forgets them, gives their bytes back to the askers' memory, and each asker may ask again. A client scoped to a subtree is refused it.
- **Kept on the host.** `rhizo module request` saves each lockfile taken as `<state>/requests/<number>-cell<asker>.lock`. It then shows every lockfile saved there, newly taken or from before, with its number, asker, size and text. The directory outlives `rhizo down`, beside the audit log, and the operator removes a file once dealt with. Building from one is `rhizo module build <file>`, by hand.

**Private `pip install`, as built** (task 3.3):

- **Privacy needs no new kernel code.** A cell's files are its own copy-on-write copy of the files it was started from, so what pip writes into the agent's `site-packages` lands in the agent's copy alone. A sibling, a cell of another domain and the files themselves never see it, and it goes with the agent's memory when its tree ends. Nothing of it reaches the module table: only the host loads modules.
- **pip from its wheel.** The packages cell (the dynamically linked CPython of `add-pip-packages`, kernel feature `packages`) carries pip 26.3.1 (MIT, pinned by SHA-256 in `xtask/src/packages.rs`) as `/app/pip.whl`, run in the agent's interpreter from the wheel as `python pip.whl/pip` runs it. `cells/python/pip_agent.py` runs `pip install --isolated --no-cache-dir --no-compile`. At packing, the same script installs under a thrown-away `--root`, so the standard library modules pip imports are packed.
- **Modes stay fixed.** pip reads the mask with `umask` and sets the modes of what it installs with `chmod`. Files in Rhizo keep fixed modes (0644, directories 0755), so `umask` answers 022, the mask they show, and a change of mode of a file that exists succeeds and changes nothing (`linux-abi`, "Fixed file modes"). No per-cell state is added, so nothing new goes into a snapshot.
- **The index is the fake model server's.** For the test it serves one package, `rhizo-private`: a PEP 503 page and a stored wheel (`xtask/src/hostnet.rs`). The agent reaches it through its egress (`wire::model_egress`), its sibling has none.

## D5a. The package proxy (`rhizo proxy`)

The builder's only way out is a minimal proxy that Rhizo ships. It is a
subcommand of the `rhizo` binary, so there is nothing else to install.
Its whole job is to serve exactly the files a lockfile names, with
exactly the hashes it names, from exactly the configured index.

**Scope.**

- It speaks the read-only parts of the Python package index protocol:
  PEP 503 and PEP 691 "simple" pages (HTML and JSON), and file downloads.
  It serves nothing else: no uploads, no search, no other paths.
- **Allowlist from the lockfile.** For each build, the proxy loads that
  build's lockfile.
  - A simple page lists only the distributions the lockfile names, and
    only the files whose SHA-256 the lockfile pins.
  - Any other project, version or file gets `404`, and is logged.
- **Upstream.** Only the configured index and its file host (default
  `https://pypi.org/simple/` and `https://files.pythonhosted.org/`, or an
  internal mirror's URLs in `~/.config/rhizo/proxy.toml`).
  - TLS is verified against the system's roots, or a CA file the
    configuration names.
  - Redirects are followed only to those hosts.
  - The proxy never connects anywhere else, whatever a request says.
- **Hashes.** A file is streamed from upstream into a temporary file and
  its SHA-256 computed, then compared with the lockfile's pin before a
  single byte reaches the builder. A mismatch gives `502`, a log record,
  and the build's failure.
  - Verified files are kept in a content-addressed cache
    (`$RHIZO_STATE/proxy/cache/sha256/<hash>`), so later builds and
    air-gapped hosts can work from the cache alone (`--offline`).
- **Per-build access.**
  - `rhizo module build` starts the proxy, or uses one already running,
    and registers the build with a random token. The builder's index URL
    is `http://<proxy>/<token>/simple/`.
  - Requests without a live build's token get `403`.
  - A build's token dies when the install ends (the builder says so, or
    the host does at `freeze`), before the builder is frozen (D5).
- **Limits.**
  - Files: at most 1 GiB each (configurable).
  - Connections: at most 8 at once per build.
  - Builds: a total time limit per build.
  - Upstream fetches: retried at most twice.
- **Where it runs.** On the host that runs the VM, as the operator's user
  (or a dedicated `rhizo-proxy` user in a system install, with a systemd
  unit that `rhizo` installs).
  - It listens only on the address the guest reaches the host by: the tap
    device's host address on Firecracker and Cloud Hypervisor; on QEMU's
    user network, a host loopback port that the guest sees through the
    gateway. It never listens on all interfaces.
  - That address and port is the `index` exception in the deny floor,
    given only to builder cells. Agents can never reach it: their floor
    keeps it denied.
- **The link from the builder to the proxy is plain HTTP**, inside the
  host. Integrity comes from the pinned hashes, which the proxy checks
  and pip checks again (`--require-hashes`). Confidentiality is not
  needed for public packages.
- **Logging.** One JSON line per request, appended to
  `$RHIZO_STATE/proxy/proxy-<date>.jsonl`, with these fields:
  - time and build identifier;
  - client address;
  - method and path;
  - the decision (`served`, `denied`, `hash-mismatch`, `upstream-error`);
  - the upstream URL, SHA-256, bytes and duration.

  A summary of each build (files served, denials, mismatches) goes into
  the audit log of H-D18, so a module's review shows exactly what was
  fetched.

**Code.** About 600 lines in `cli/`, with `ureq` (MIT or Apache-2.0) and
`rustls` (Apache-2.0, ISC or MIT) as an HTTPS client, and `sha2` (MIT or
Apache-2.0). These are host dependencies only, justified in the change's
`deny.toml` entries. Host tests use a fake upstream and cover:

- a project outside the lockfile;
- a version outside it;
- a file with a wrong hash;
- a redirect to another host;
- a missing token;
- a file over the size limit.

Alternatives:

- **An existing mirror or proxy** (devpi, bandersnatch, a generic caching
  proxy). Rejected as the default: none restricts to one lockfile and
  checks pins before serving, and each is a large service to operate. An
  existing internal mirror can still be the proxy's upstream.
- **Downloading all wheels on the host before the build and giving the
  builder no network.** Kept as `--offline` from the cache. The online
  path stays, because resolving which files a lockfile's pins name
  needs the index's pages.

**Task 3.0, as built** (`cli/src/proxy.rs`, `rhizo proxy --lock <file>
[--listen <addr:port>] [--build <id>] [--offline]`):

- **Dependencies.** `ureq` 3 without its defaults (no gzip, no bundled
  roots), `rustls` 0.23 with `ring` (Apache-2.0 AND ISC) as its
  cryptography rather than aws-lc-rs (much larger, OpenSSL-licensed
  parts): ring has no post-quantum key exchange, which buys nothing for
  public files checked by pinned hashes. `rustls-native-certs` loads the
  system's roots. `deny.toml` allows ISC for ring, `rustls-webpki` and
  `untrusted`. `sha2` was already in the tree (through `scrypt`).
- **Upstream** is read as PEP 691 JSON pages only (PyPI and current
  mirrors serve them); the proxy serves HTML or JSON as the builder asks.
  Upstream URLs must be `https://` and end in `/`; no HTTP proxy is used,
  whatever the environment says.
- **The cache** keeps each file's name beside it
  (`cache/sha256/<hash>.name`), so that `--offline` can list a pinned
  project's files from the cache alone.
- **Tokens.** The host ends a build (`Proxy::end`, and `rhizo proxy`
  when its standard input closes); a token also dies after the build time
  limit (`build_secs`, default an hour). A file is served only if the
  build's own lockfile pins its hash and, online, a page the build read
  listed it.
- **The build summary** is a host record in the audit log,
  `{"prev": ..., "host": {"kind": "proxy-build", ...}}`, appended under
  the log's lock to the file `audit/head` names; the background server
  re-reads the head under the lock before each line, so the chain stays
  whole. `rhizo audit verify` counts host records outside the kernel's
  sequence numbers.
- **Configuration** (`~/.config/rhizo/proxy.toml`): `index`, `files`,
  `ca`, `max_file_bytes`, `build_secs`.

## D6. A small static chat agent

Today the chat template carries CPython: tens of MiB of interpreter for an
agent that mostly sends HTTP requests and prints text (`snapshot.file_bytes`
measures it). A new static chat agent, `cells/c/chat.c`, is linked
statically with glibc like the other C cells:

- it speaks the same OpenAI-compatible protocol;
- it reads a line from its input, sends the conversation, prints the
  answer and the timing line, exactly as `agent_chat.py` does in its
  transcript;
- it parses JSON with a small parser of its own (only the fields it
  needs);
- tools that need Python (the snippet tool) add the `python` module on
  first use, through `rhizo-mod`'s C client, and send the snippet over the
  `repl:python` interface;
- file tools (read, write, list) run in the agent itself.

`agent_chat.py` stays: it is the CPython workload and the existing
transcript. `rhizo chat` gains `--agent static|python`. **The static agent
becomes the default** in the same change that adds it, once it passes the
recorded transcript (the user's decision 7). `--agent python` keeps the
CPython chat agent. Both pass `--egress model` (H-D7).

Expected effect (to be measured, not promised):

- the chat template's memory and file size drop by roughly the size of
  CPython for conversations that never call a Python tool;
- the first snippet pays one `module.add_us`.

Alternative: a `no_std` Rust agent. Rejected for now: HTTP, JSON and
`getaddrinfo`-free sockets are simpler with glibc. The C cells are built
the same way already.

**As built (task 4.1).**

- **Byte for byte.** `chat.c` writes its requests as Python's
  `json.dumps` does (`", "` and `": "`, `\uXXXX` escapes in lower case,
  surrogate pairs), with `agent_chat.py`'s system prompt and tool list as
  constant JSON, so the fake model, which answers by a hash of the
  request, holds the same conversation with both agents. Its JSON parser
  reads whole values (strict strings, depth 64), and the tool errors read
  as Python's, except the "Did you mean" hint Python 3.13 adds to an
  unexpected keyword.
- **Module `python` comes from `rhizo chat`.** When no `python` is
  loaded, `rhizo chat` runs the kernel's CPython serving `repl:python`
  (`rhizo_module.py serve repl:python`), freezes it where it prints
  `warm`, as builders are (D5), and loads it with `LoadModule` as
  `python 3.13`: unsigned, digest zero (it comes from no file), no
  egress, at least 32 MiB and two sockets (a child with none cannot open
  its channel to its agent). The agent's module policy allows `python`,
  unsigned, one child, with the host as approver (no add of it asks); its
  limits are its module budget and as much again (64 MiB, 8 sockets, one
  descendant), since a module budget needs limited memory, sockets and
  descendants.
- **One add per copy.** The first snippet adds `python` (`rz_add`) as
  `python-1`; later snippets use its channel. A fork of the agent finds
  the channel reset (D7): whenever the channel fails, the agent adds the
  module again under the next label and sends the snippet again, once.
- **The snapshot-file part of the `control` step keeps `--agent python`.**
  A cell loaded from a file comes back with no module policy (D7), so the
  static agent loaded from one could not add `python`.
- **Only the control kernel embeds `chat`** (about 800 KiB); the test and
  benchmark kernels read it as not built until a benchmark runs it.

## D7. State, snapshots and fork

- The module policy, with its budget and what is in use, is cell state:
  snapshot format version 14 (the delta page records of D4 came with
  version 16).
  - **How version 14 holds it (task 1.6).** The tree section holds the
    policy: its kind (empty or not), approver and entry count in the
    fixed part's last bytes, which version 13 writes as zeros, and the
    budget and entries after the wipe ranges. A version-13 section so
    reads as the empty policy, and the upgrade step from 13 changes only
    the version, as the one from 12 does. What of the budget is in use is
    not written: it is the charges of the agent's module children, which
    stay in the tree while it is suspended and count when it resumes, and
    a snapshot loaded from bytes comes back with no children (as a fork
    does), so nothing of its budget is in use. Loaded from bytes, its
    policy is intersected with the one the host gives it, as its egress
    is: a root gets the empty policy, since loaded bytes hold no
    authority.
  - The tree section is rewritten in place when the host records the
    node's policies (`set_tree`), so every capture keeps room for the
    largest section without a module policy (about 2.7 KiB, as before
    version 14). The room is capacity, not zeroed, so suspends cost no
    more (zeroing it cost about 1,400 instructions each,
    `cell.crowded_suspend_insns` +1.7 %). A module policy, which few cells
    have, grows the snapshot's bytes by exactly what it needs (at most
    about 10 KiB: the most entries, 64, with the longest labels), copying
    them once on that suspend. Room for the largest policy in every
    snapshot cost the laptop scenario's 45 cells about 400 KiB
    (`laptop.memory_bytes` +5.6 %, issue #240), decided by the
    coordinator.
- A module child is an ordinary child cell, carved from its agent's
  module budget. It always cascades: the agent's capabilities end with it
  (D3, in the tree).
- A fork of the agent by the host follows H-D13. The channels to its
  module children read as reset in the copy, and the copy has no
  children, so it adds its own modules again when it needs them. Each add
  is one warm template copy (`module.add_us`), and the copy's whitelist
  and budget are the agent's.
- A pending approval is not snapshotted. A suspended agent's pending
  request is refused, and the agent asks again after its resume.
- **Accelerators.** A module that needs an accelerator names the rights
  (`infer`, `compute`) and the accelerator budgets it needs in its
  manifest. Its child gets an accelerator handle only by derivation from
  one the agent holds, within the agent's budgets and its exposure
  ceiling (H-D24); an agent without one gets the module without it, or a
  refusal if the manifest requires it. The broker behind it is
  `add-accelerators`' design.

## D8. Tests and benchmarks

The hostile tests check every place where a capability could add
authority:

- **Add a module.** An agent adds `numpy`, sends a computation over the
  `repl:python` channel, and reads the answer.
- **Module children reseed.** Two agents in two domains each add
  `python` and evaluate `random.random()`; the answers differ. The
  builder's token is refused by the proxy once the builder is frozen.
- **Refusals.** A module not in the whitelist, one over the budget's
  children or memory, an unsigned module, and one whose request asks for
  egress beyond the agent's are each refused with their reason.
- **Module children ask their agent.** A module with the default policy
  sends `add` and is refused with `EACCES`; the agent then adds the
  module as a sibling and passes a message-only handle, with which the
  requester opens a channel but cannot observe or control its sibling.
- **Delegation.** A module given a delegated policy adds a grandchild
  within its slice. Delegations that name an entry the agent lacks, a
  budget above what is left, or egress above the agent's are refused,
  and so is an add past depth 16.
- **`requests` grants nothing.** An agent with egress `model` adds
  `requests` (approved). The child's connection to any host other than
  the model fails with `EACCES`.
- **Approvals.** A parent approver and a host approver both work: approve,
  deny, deadline, one pending request per cell. A root agent's `ask`
  module, and its module with `egress = "granted"`, both wait for the
  operator.
- **Signatures and keys.** `rhizo module load` refuses each of:
  - a changed byte;
  - an unknown key;
  - a key used outside its validity;
  - a revoked key or digest;
  - a revocation list with a lower sequence number or a bad signature;
  - a group-writable trust directory;
  - a delta file without its base.

  After `rhizo keys rotate`, the old key's files load until the end of
  the grace period, and not after.
- **Package proxy.** Each of these is refused and logged: a project
  outside the lockfile, a version outside it, a wrong hash, a redirect to
  another host, a missing or dead token, a file over the size limit. An
  agent cell cannot reach the proxy at all, because the floor denies it.
- **Builder.** It reaches only the package proxy (anything else gives
  `EACCES`). A hash mismatch in the lockfile fails the build. Two builds
  give equal tree digests. Its domain gets no channel from agents.
- **`pip install` stays private.** An agent installs into its own cell.
  Its sibling and another domain do not see it, and nothing of it remains
  after its tree ends.
- **Static chat.** The static chat agent passes the recorded chat
  transcript, adding `python` at the first snippet. `rhizo chat` with no
  `--agent` starts it.

Benchmarks:

- `module.add_us`: from the `add` request to the first reply from the
  module child, for `python` and for `numpy`, against
  `workload.cpython_warm_us` and `workload.numpy_warm_us`.
- `module.extra_bytes`: deterministic memory of each extra module child
  that has added nothing yet. It should be close to `cell.idle_bytes`
  plus the pages its warm-up left private, thanks to the sub-template
  copy-on-write.
- `module.file_bytes`: the size of `python+numpy` as a delta file against
  a full file.
- `chat.static_bytes`: the static chat template's memory, against the
  CPython chat template's.
- `chat.static_turn_us`, against `chat.turn_us`.
- None of the gated metrics of `add-cell-hierarchy` may regress: modules
  add no path to system calls, switches, forks or the network.

**Benchmarks as built (task 5.1).**

- **Where they run.** The module metrics run in the numpy kernel
  (`bench-cell` with `packages`, 1 GiB), after numpy's, on the
  packages' dynamically linked CPython. It is the only kernel with numpy,
  and it prints them on a `rhizo-modules` line. The chat metrics run in
  the control benchmark beside `chat.turn_us`, through the control
  protocol, as `rhizo chat` does.
- **`module.add_us` and `module.add_numpy_us`.** Two metrics, since one
  name holds one figure per VMM. The agent (`module_agent.py time 6`)
  times each add itself with `time.monotonic_ns`, from the request to
  the reply to an empty `repl:python` request. Every child stays, since a
  closed channel does not end its module, so the six of each must fit
  the module budget. Both modules are therefore loaded at least 32 MiB,
  as `rhizo chat` loads `python`, so that twelve reservations fit the VM.
- **`module.extra_bytes`.** The VM's free memory after the first
  `python` child less that after the sixth, over five, each child idle
  in its read.
- **`module.file_bytes` and `module.full_file_bytes`.** The module
  builder makes full files only (D5), so the sub-template is made
  in-kernel: a base template (`module_agent.py base`, frozen at `warm`)
  and a copy of it frozen after `import numpy`. Both are exported, and
  the copy's file is made a delta against the base's with
  `rhizo_snapshot::delta`, as the host would. The templates are dropped
  before the delta, which holds both files twice.
  - First measure (x86_64, QEMU `microvm`, TCG): 159 MB against 171 MB.
    numpy's import (OpenBLAS's buffers among it) is most of the file,
    and the interpreter's heap pages it touches differ from the base's.
- **`chat.static_turn_us` and `chat.static_bytes`.** The turns of
  `chat.turn_us`, with the static agent under the module policy and
  limits `rhizo chat` gives it, after `python` is loaded as `rhizo chat`
  loads it. The first turn's snippet adds the module. `chat.static_bytes`
  is the static agent frozen once ready and saved, beside
  `snapshot.file_bytes` (the CPython agent after a turn), on QEMU VMMs
  as that is.
  - First measure: 539 µs against 2,572 µs a turn, and 1.05 MB against
    18.0 MB.
