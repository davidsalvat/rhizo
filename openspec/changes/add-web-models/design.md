# Design

## Context

Read on 30 December 2026, in each one's own documentation: Ollama's API, FAQ,
context length and cloud pages; the README of `llama-server`; the manual of
`nvidia-smi`; OpenAI's "Sign in with ChatGPT" for open-source apps; Anthropic's
legal page and its OpenAI-compatible interface; GitHub's Copilot SDK. **None of
it was tried**: this machine has no graphics card, no Ollama and no account.
What only a trial can tell is marked "to try", and has a task.

Today the agent is given the address of the model server and the model's name as
arguments. It sends the whole conversation with every request
(`/v1/chat/completions`), waits for a whole answer, and keeps nothing at the
server. That makes the rest simple.

## D1. The gate

A process of its own, `rhizo gate`, stands between every agent that `rhizo`
gives a model to (`chat`, `web` and `run python-agent`) and that model. It
listens on one port, on the address by which cells see the host. Each
conversation gets an address there with 128 random bits in its path, and its
cell may reach only that port. For the agent it is a model server like any
other, so **the agent does not change**. `rhizo run --egress model`, by hand,
stays as it is.

### Where it lives

| | (a) In `rhizo web` and in `rhizo chat`, each for its own | (b) In what `rhizo up` leaves running |
|---|---|---|
| An agent left by Ctrl-C or a closed page | has no model | keeps it |
| `rhizo chat N` and `rhizo web N` later | cannot give it back: the agent has an address that nobody serves, unless both keep ports and paths in files | work as today |
| A cell saved, and loaded in the next `rhizo up` | has no model | keeps it, if the list of paths is kept (below) |
| Two programs with the same model | two gates, two sets of keys and counts | one |
| Code, beyond the gate itself (some 400 lines in both) | some 100: a gate per command, and keys and counts that two processes write | some 250: a socket with its requests, a process that is started and ended, the kept list |
| When it fails | with its command | is started again |

**(b), in a process of its own.** The second row decides: (a) breaks
`rhizo chat N`, which works today. And not inside the background server: that
process holds the channel that controls every cell, and the gate reads what
cells send and holds the keys. Apart, a fault in one gives nothing of the other.
The lines are guesses.

- **Started** by the background server when a command first asks for it, or with
  the VM if there were conversations before in this state directory. A VM that
  nobody talks in has its VMM and nothing else. It ends with the VM; should it
  end alone, it is started again, and goes on from its list. Both sockets are the
  background server's, which hands them to each process: who connects in between
  waits for the next one instead of being refused.
- **Asked** through a socket of its own in the state directory (0700), a line of
  JSON for each request: `open` (the server's address and the model: gives the
  port and the path), and, each with the task that needs it, `model` (another
  for a path), `close`, `used`; and, with section 2, to keep, replace and remove
  a key. **None gives a key back.** The control
  protocol does not change, and `rhizo scope` does not pass this socket on.
- **Confined** as the package proxy is, but that it may open TCP connections: no
  file but those of its directory (`gate/`), no other program, no socket by
  path, so not the control socket either. A kernel without Landlock (before 5.13, or
  with it off) cannot keep files from it: the server's log says so, and the rest
  holds.
- **What it keeps**, in `gate/gate.json` (0600, replaced whole): for each path,
  its digest, the server, the model, the limit and what was used. A path itself
  is written nowhere. The port is in `gate.port`, which the background server
  writes, as it is the one that listens. So a limit holds after a
  restart, and a cell saved and loaded in a later VM finds its model. If another
  program has the port, the agents from before have none, and `rhizo up` says
  so. On another computer a saved agent has no model.
- **A path ends** when its task is deleted. The gate does not know when a cell
  ends: at 1,024 paths, the one unused for longest goes.
- **A background server from before this change** has no gate: the commands say
  to run `rhizo down` and `rhizo up`, and never go around it.
- **Rights and records** (D2): `rhizo web` checks the session, as only it knows
  sessions. The gate writes the record before it acts, whoever asks. Who can
  open the socket can open the control socket too: they are the owner.

### What it takes

The gate takes one kind of request, `POST <path>/v1/chat/completions`, and
answers everything else with 404. Of the request it reads only `messages` (text,
and tool calls with their results) and `tools` (functions), each checked and
passed on as it was written. It writes a new
request with those and with what the host decides: the model, the limit of the
answer, the key. So a cell cannot name another model, ask for a dearer service or
have the provider fetch an address.
The answer is built anew too: the message, its tool calls and nothing else.

- **What a cell holds** is its task's path. It is no key: it opens one task's
  model, within its limit, from this computer. The answer to a path that is
  another's in part, or nobody's, is the same, so it tells nothing.
- **A task and the copies made of it share the path**, as a copy has its
  origin's memory. So they share the model and the limit: six ideas do not have
  six limits. Comparing two models is done with two tasks.
- **Bounds**: 5 MiB a request (the agent writes 4), 1 MiB an answer (what it
  reads), 8 requests at once a path and 64 in all, 10 s for a request to arrive
  and an hour for its answer. A connection may stay open between requests, as the
  agent's does: 256 at most, and one more closes the oldest.
- **Browsers**: a request with an `Origin`, or that is not `application/json`,
  is refused. A page open on this computer cannot spend the owner's money.
- **When the agent goes away** (Stop, or its cell ends), the connection to a
  local server is closed, which is how it learns to stop. A hosted request is
  let finish and is counted, as it may be charged.

**Considered: the accelerator broker's `api` engine.** It already keeps a key on
the host. But it speaks tokens of one byte, with no system message and no tools;
serves one model, fixed when the VM starts; speaks plain HTTP; and is reached
through accelerator handles, which the agent does not use. Making it do this
would change the agent, `rhizo up` and the broker. The gate is smaller. What
both need is shared where it exists: the HTTPS client is the package proxy's.

**Considered: only hosted models through the gate.** Two ways to a model, and
"only the model of its task" would hold in one of them.

**Considered: a port for each task.** The kernel's egress policy would then tell
tasks apart, but not a cell from another program of this computer.

## D2. Who may administer

A session is **here** when it was opened with the link `rhizo web` prints for
127.0.0.1, and **network** when it was opened with the password of `--lan`. The
server writes that down when the session begins. No request can say or change
it.

What administers is a kind of request of its own, apart from the page's other
commands. One place in the server asks whether the session is **here**, before
the request's content is read, and answers 403 if not. A command added later has
to be put on one side or the other to compile.

- **A network session** cannot administer. As `--lan` serves only the network
  (`add-web-chat`, D5), a `rhizo web` started so has no administration: its
  tasks use the model of its arguments, which is local. No hosted model is
  offered, so nobody on the network spends the owner's money.
- **After a restart** no session is left, so none has a right left over.
- **A cell** reaches the gate's port and not the page's, has no link, and the
  gate has no such function. What it prints is shown as text (`add-web-chat`,
  D7) and starts nothing.
- **Another page** of the same browser fails as it does for every command: the
  cookie, the token and `Origin`.

**What a second confirmation is.** Where something is taken away, the first
request does nothing: the server answers what would be affected, with a number
that works once, for one minute, for that session and that action. Only a second
request with it acts. If what is affected changed meanwhile, it asks again. The
page shows the server's words, not its own. This change uses it to unload a
model a task uses and to remove a key; approving and ending cells will too.

**Records.** Each of these writes a record in the host's audit log
(`audit::append_host`, chained like the rest) **before** it acts; if the record
cannot be written, nothing is done:

| Action | What the record says |
|---|---|
| Model of a task, at its start or changed | the task, from which model to which |
| Unload | the model, and the tasks that used it |
| Key kept or removed | the provider's name and address, never the key |
| Hosted model accepted for a task | the task, the provider, the limit |
| Limit raised | the task, from and to |
| Signed in, signed out | that it happened, and with whom |

**If it opens to the network later**, as a permission of its own change: an
option of each start, never kept; a second password, so that who may talk may
not administer; typed again for what has a second confirmation; keys and
sign-in still only from here; and records with the session's address. Nothing
here has to be undone for it.

## D3. What is there

For the server of `--llm`, asked while the list is open, at most every 5 s:

| It answers | The page shows |
|---|---|
| Ollama: `/api/tags` and `/api/ps` | each model with its size on disk, parameters and quantization; the loaded ones with their size in memory, how much of it on the graphics card (`size_vram` of `size`), their context, and until when |
| Only `/v1/models`, as `llama-server` | the names, and "this server does not say what is loaded nor its size". The model `llama-server` runs is the one it has: no choice is offered with one name. Its mode with several models has more, left for when somebody uses it |
| Nothing, or something else | "the model server does not answer", and the model of the arguments |

**Some of Ollama's models are not on this computer.** Its cloud models are in
the same list, with a `remote_host`. The page treats those as hosted: the
warning and the limit of D9 and D10. One whose `remote_host` it does not
understand counts as hosted too.

When Ollama says what a model can do (`capabilities`), those that do not chat
are left out, and one without `tools` says so.

**All of it is text of a stranger**: 1 MiB an answer, 500 models, 200 characters
a name, numbers checked, 5 s; control characters written out, shown as text. A
name is accepted from the page only if it is in the list the server last read,
but for a hosted one typed by hand (D8), which has the same bound.

## D4. What fits

The total and free memory of each card come from the host:

    nvidia-smi --query-gpu=index,name,memory.total,memory.free --format=csv,noheader,nounits

The arguments are fixed, nothing of the page goes into them, and no shell runs
it. It has 2 s and 16 KiB, and runs at most every 5 s while the list is open.
Without it (another maker's card, a Mac), when its answer is not numbers, or
when `--llm` is another computer, the page says "not known" and still lets one
choose.

**It is an estimate, and the page says so.** A model takes its weights and also
memory for its context, which grows with the context's length and with the
requests served at once. Ollama does not say it before loading. So:

- of a model loaded before, while `rhizo web` runs, the size Ollama gave then;
- of another, its size on disk, a fifth more, and 1 GiB. That is **our guess**,
  not a figure of Ollama's. The trial on the owner's card corrects it.

| Compared with | The page says |
|---|---|
| free memory: less | "should fit" |
| the card's memory: less, but not what is free | "will not fit beside X" |
| the card's memory: more | "larger than the card: part would run on the processor, slowly" |
| no figure | "not known" |

With several cards their memory is added, as Ollama spreads a model that does
not fit in one.

**What happens when it does not fit**, by Ollama's documentation: the request
waits until a loaded model is idle; that one is unloaded and the new one loaded.
Nothing fails, but two tasks on two such models take turns, and each turn loads
a model again. The page says it: "will not fit beside X: the two would take
turns, each waiting for the other". It never forbids: the estimate may be wrong.

## D5. Choosing

**For a new task**: the box where one writes shows the model's name; it opens
the list, which says of each what D3 and D4 know. Unless another is chosen, it
is the model of the arguments. The page remembers the last local one chosen,
never a hosted one.

**Within a conversation**: the gate changes the name it puts in, from the next
question on. **No message to the agent and no new cell.** The files, the tools
and the conversation stay. What it costs, said before accepting:

- The new model reads the whole conversation again: slower the first time, and
  with a hosted one, charged.
- What the old one had computed is of no use to the new one.
- If the new one's context is known and smaller than the conversation, the page
  says so.
- It is changed for the copies of the task too (D1), which are named.

It is refused while the task, or a copy, is answering. A line in the
conversation says from where another model answers. Whether models take each
other's tool calls well is to try.

**A short context.** Ollama gives 4,096 tokens by default on cards of less than
24 GiB, the owner's among them. Its documentation asks for 64,000 at least
for agents, which a card of 16 GiB may not hold beside the model. With tools
4,096 are a few questions; what happens to the rest is to try. So the page says it of a task with tools
whose model is loaded with less than 16,384 (`context_length` of `/api/ps`; the figure is ours).
The gate cannot ask for more: Ollama's page of its OpenAI interface says there
is no way to set it there. It is set in Ollama, and the page and the guide say
how, and that it takes more memory:

- for one model, a file with `FROM NAME` and `PARAMETER num_ctx 16384`, and
  `ollama create NAME-16k -f FILE`, which the list then shows;
- for all, the slider in the settings of Ollama's application, or
  `OLLAMA_CONTEXT_LENGTH=16384` where `ollama serve` is started.

**Two tasks, two models at once** needs nothing more: each has its own path.
Whether both stay loaded is Ollama's to decide (3 for each card unless
configured, if they fit).

## D6. Unloading

`POST /api/generate` with the model's name and `keep_alive: 0`, which Ollama
documents for this. Only offered with Ollama, and for a loaded model. If a task
uses it, the second confirmation names the tasks. It is refused while one of
them is answering: what Ollama does then is not documented. Their next question
loads it again; nothing is lost but that time.

Other programs may be using it, which the page cannot know, and says.

## D7. Downloading models: later

Ollama has it (`POST /api/pull`, with its progress). It would take: a name typed
by a person, so words that go to a program that writes on the disk; its size
before starting, which Ollama's own interface does not say; the free disk where
Ollama keeps its models, which it does not say either, and on a Windows is
another system's disk; progress and cancelling; and deleting, or the disk only
fills. A change of its own. Until then, `ollama pull`, and the list shows it.

## D8. Hosted models by key

The administrator gives a name, an address (`https://…/v1`) and a key. The
server asks the address for `/models` with it. If that works, it keeps the
three; if not, it says the status and keeps nothing.

- **Kept** in `models.json` in the state directory (which is 0700), mode 0600,
  as `rhizo registry login` keeps its own. As it is, not encrypted: who reads
  the owner's files has it. The guide says to make a key only for this, with a
  limit at the provider.
- **Never anywhere else**: not in an argument, the environment, a log, an audit
  record, the VM, a cell or a snapshot. The type that holds it has no `Debug`.
  No answer to the page has it, nor part of it: it can be replaced or removed,
  not seen. It is in the request that brings it, on 127.0.0.1.
- **Providers quote keys in their errors.** So a provider's error is never
  passed on, to the page or to the agent: only its status and words of ours.
- **HTTPS only**, checked against the system's authorities, no redirect
  followed. Another server cannot pass for the provider and get the key. The
  key exchange is not of the kind that resists a future quantum computer, as
  for the registries.
- **Models**: from `/models`, with D3's bounds and a box to search; or its name
  typed, as some providers do not list them.
- Several providers may be kept. Each task has one model of one of them.

**Claude** works so, with a key: Anthropic has an OpenAI-compatible interface,
with tools and the count of tokens. Anthropic says it is meant for testing and
comparing models, not as a lasting solution, and it has no prompt cache, so long
conversations cost more. If it is much used, its own interface is a change to
come.

## D9. What leaves the computer

Before the first message to a hosted model, and before changing a conversation
to one, the page says, and the server requires accepted:

> This conversation will leave your computer. PROVIDER receives everything you
> write here, and what the agent reads in its files or gets from its tools. It
> may cost money. Limit for this task: 200,000 tokens.

Changing to one says also that **all that was said until now** goes. The task
shows the provider's name all the time, and the tokens used of the limit.

## D10. The limit of a task

**In tokens, not in money.** Providers tell the tokens of each answer, but not
the price in a way all share. A price typed by hand would go stale and give a
false figure. So the page also says to put a limit in money at the provider,
the only one that can hold it.

Tokens add up faster than one expects: each question sends the whole
conversation again, and each tool call is one more request. 200,000 is the
proposal; it can be changed before starting and raised later.

- Before a request, the gate sets aside its size (a token for every 3 bytes)
  plus the longest answer it allows (`max_completion_tokens`, at most 8,192). If
  that is over what is left, the request is not sent.
- When the answer comes, what the provider counted takes its place. If none
  comes, or it does not count, what was set aside stays as used.
- So it holds with several copies asking at once. **It can be passed by one
  request**, if the text takes more tokens than guessed or the provider ignores
  the limit of the answer. Said in the guide.

At the limit the agent's question fails, the page says why, and an administrator
may raise it. The counts are kept with the paths (D1).

## D11. Plans one signs in with

**ChatGPT: yes**, last, on what OpenAI documents today as a preview:

- **Conditions.** For open-source projects and personal ones that run locally;
  people with Plus or Pro. Rhizo is MIT and `rhizo web` runs on one's computer.
  Paid or remotely hosted applications have to ask first. The owner reads
  OpenAI's terms before the first release with it.
- **Registering.** Nothing beforehand and no secret: the first sign-in starts as
  `dynamic_agent_client` and brings back an identifier for this installation and
  account, which is kept. We send a random identifier of the computer.
- **The sign-in** is in the browser, at OpenAI. `rhizo web` never sees the
  password. It uses PKCE, `state` and `nonce`, and checks the identity token's
  signature, for which `ring`, already here, is named as a dependency.
- **Kept** as the keys are (D8), in the same file. The token that renews the
  others changes each time, so both are replaced together. Signing out deletes
  them here; the page says where to remove the permission at OpenAI.
- **Requests** go to the public Responses API, another shape: the gate
  translates messages, tools and answers. A piece of its own, with its tests.
- **The limit is weaker**: this way takes no limit of the answer. The gate
  counts, and stops the next request. The plan has limits of its own, and the
  page links to where OpenAI shows them, as it asks.
- **To try first, before writing any of it.** The browser comes back to
  `http://127.0.0.1:PORT`, and OpenAI does not allow `localhost` instead. On the
  owner's Windows with WSL2, 127.0.0.1 may not arrive (`add-web-chat`, D4). If
  it does not, one copies the address the browser ended at into the page.

**Claude: no.** Anthropic does not let other programs offer its sign-in, nor
send requests with a plan's credentials. By key only.

**GitHub Copilot: no.** Its SDK is allowed to use the signed-in person's plan,
and has a mode, `empty`, that starts with no tools. But what it runs is not a
model: it is an agent of GitHub's, a program with its own tools for files and
commands, on the host, as the owner. That they stay off would rest on a setting
of a program we do not build, right in every version. An agent outside a cell is
what Rhizo exists to avoid. It can enter another way: that program *inside* a
cell, as another agent. Another change, with its own question: its token would
be in the cell.

**No sign-in is taken from another program's files**, whichever it is.

## Considered

- **A message to the agent to change model**: another kind of line on its input,
  in both agents, for what the gate does without them.
- **A new cell that takes the conversation over**: the files, the modules and
  the tools' state would have to go with it.
- **Asking the cards through NVIDIA's library** instead of its program: a
  dependency and `unsafe`, for two numbers every 5 s.
- **`rhizo web` loading models itself before a question**: Ollama does it with
  the first one. The page says "loading" when the model is not in the loaded
  list.

## Risks

- **The gate is a new door towards cells**, in the process that holds the keys.
  One path, few fields, everything bounded, no `unsafe`, confined, and tests
  with hostile requests. The review reads it whole.
- **One process for all the models.** If it is stuck, no agent answers. It has a
  time for all but the model's answer, and `rhizo down` ends it.
- **A hosted model can tell the agent anything**, as a local one can. The agent
  is in its cell. New is that what it reads can leave through the provider, which
  is what D9 says.
- **Others' interfaces change**, and ChatGPT's is a preview. Each has its own
  piece: if one breaks, the rest go on.

## For the owner to decide

1. 200,000 tokens as the limit a task starts with.
2. That with `--lan` the page administers nothing, not even from this computer.
3. ChatGPT last, and Copilot not in this way.
