# Design

Read in main at 8ee879f. Nothing here was tried. What only a trial can tell is
marked "to try".

## D1. What there is and what is missing

| Needed | There is | Missing |
|---|---|---|
| Totals of a group | A child's limits come out of its parent's, and a CPU cap holds for a subtree | Nothing in the kernel. `rhizo` has to make the group's cell |
| Nothing by default | No network, no handles, no volumes unless given | Low limits by default: `rhizo run` sets none without `--mem` |
| Stop a group | `kill --tree`, `suspend --tree` | The button |
| Program or image | The kernel's programs; images by digest (`add-images`) | - |
| Tools apart from the agent | The tools' cell (`add-chat-tools`, D2, being written) | - |
| Files of the owner | Files of up to 1 MiB each, in one message | Larger ones, in parts: a protocol addition |
| Files back | - | Reading a cell's files (`add-web-chat`, 6.1) |
| Network | None, all, or up to 64 rules by address and port, within the parent's | By name (out of scope) |
| Model | One for each task, with its limit (`add-web-models`, D1, being written) | One limit for a group |
| Children of its own | A cell with the `spawn` right makes them, within its limits | The host cannot give that right to a cell it starts, but only `modules`: a protocol addition |
| Approvals | Of modules, with a code of what was shown; `rhizo approve` | Of a sheet; the page's (`add-web-models`, D2, designed) |
| Rules once | Module policies: a list with bounds, a child's within its parent's | The same idea for whole cells, on the host |
| Skills | - | All of it |
| Cells nobody uses | A deadline in the kernel, which suspends or ends a subtree; CPU time in `stats` | Telling that a cell is not used |
| Summary | The audit log, `stats`, the gate's tokens | Putting them together |

**Are modules skills?** No. A module is a runtime of its own cell, large, built
from a lockfile and signed. A skill is text with a few small files. The word for
approval, the digest and "shows all it grants" are taken from modules; the code
that builds and loads them is not.

## D2. The sheet

A TOML file, `cell.toml`, read by `rhizo` and written by the form, by the
designer or by hand:

```toml
rhizo-cell = 1
name = "csv"
purpose = "Analyse CSV files"      # words, shown as words; they decide nothing
program = "python"                 # or image = "oven/bun:1.5.0-distroless"
memory = "256M"
cpus = 1
cpu-time = "10m"
children = 0
network = "none"                   # or a list of PROTO:CIDR:PORTS
unused = "1h"
ends = "24h"

[model]
name = "qwen2.5:7b"
server = "http://127.0.0.1:11434"

[[file]]
from = "/home/me/sales.csv"
at = "/data/sales.csv"

[[skill]]
name = "csv"
version = "1.0.0"
```

- **A key that is not known is refused**, never ignored: what a person did not see
  must not be there.
- **What is left out is closed or low**: 128 MiB, 1 CPU, 10 minutes of CPU, no
  children, no network, no files, no model, suspended after an hour without work, ends after
  24 hours. The figures are guesses, to try.
- **Resolved before it is shown.** `rhizo` turns names into digests (image,
  skills, each file's content), adds what is left out, and writes the result in
  one fixed form. **Its digest is what is approved, and those bytes are what the
  cell is made from.** A file or a skill changed in between has another digest,
  and the approval does not hold. It is the rule of modules ("An approval is of
  the module shown").
- **Files are copied in**, never shared: the cell cannot change the owner's.
- **Bounds**: 16 KiB, 4 skills, 32 files. The files go to the kernel in the
  request that makes the cell, which has 1 MiB, so they hold 960 KiB together
  until larger ones can be written in parts (2.2).
  Larger ones have to be whole before the program reads them. So the cell is made
  first and does not run; its files come in parts, each counted in its limit as a write
  of its own is, and refused with the cell's end if there is no room; then it starts. If
  the connection that made it ends before that, so does the cell.
- **A key comes with what does it**, so no sheet says something that nothing holds.
  A limit of tokens (`tokens`) is refused until the model gate counts them.
- **As built (2.3): `[model]` makes the cell an agent to talk to**, the static one of
  `rhizo chat --tools none`, with 32 MiB if `memory` is left out. It reaches its
  model through the gate and nothing else. It has no tools yet, so `program`,
  `image`, `args`, `network` and `[[file]]` are refused beside it, as they would do
  nothing. The example above shows every key, not a sheet that is taken.

`children` over 0 needs the `spawn` right, which no request of the host gives to
a cell it starts. Until then a sheet that asks for children is refused, saying so.
The kernel already keeps such children within their mother's limits and network.

**Considered: the options of `rhizo run` as the format.** They have no version and
no fixed form to take a digest of, and say nothing of skills or of the end.
**Considered: one more section of a container image.** It would tie the
permissions to whoever made the image.

## D3. Who does what

| | Decides | Checks | Holds |
|---|---|---|---|
| The owner | the rules, the exceptions | | |
| An agent | nothing: it proposes a sheet | | |
| `rhizo`, on the host | | the sheet against the rules, before making anything | |
| The kernel | | | the totals, the network and what each cell reaches |

**No agent gets the right to make cells**, not even the builder. It proposes, and
`rhizo` makes. So there is one way in, with one check and one record, and a model
that is deceived can only propose.

**Considered: a cell of ours that makes the others** with its `spawn` right, which
works today. Its request has no CPU cap, image, volume or deadline, so the kernel
would have to learn them. And the check would live in the cell that reads what
models write.

**Outside the kernel**: the sheet, the skills, the rules, the cards, the agents,
the summary and telling that a cell is unused. The kernel needs to know none of
it, since a mistake there still leaves the group within its totals and its network.

## D4. The group

A group is a root cell of ours that does nothing (the kernel's `idle`), holding the
totals: memory, CPU cap, sockets, number of cells and network. Every cell of the
group, the agents included, is a child of it. So:

- the totals hold even if `rhizo` is wrong, or is not running;
- no cell of the group gets a network that the group does not have;
- stopping the group is one request, which `rhizo` already has.

**What it costs**: the kernel sets a memory limit aside whole, so a group of 2 GB
needs a VM with 2 GB free for it, used or not. The page says it with the `rhizo up`
line that is enough. Within a group, one busy cell can make another wait longer
than a cell of another group would; no bound is given for it yet.

**Considered: adding up on the host**, with every cell a root. Nothing set aside
that is not used, but a mistake or two requests at once would pass the total.

## D5. The rules

One file for each group in the state directory (0600), written only by the page
or by the owner, never from a cell:

```toml
rhizo-rules = 1
memory = "2G"
cpus = 2
cells = 8
network = "none"
each-memory = "512M"           # and each-cpus, each-cpu-time, each-sockets, each-ends
programs = ["python"]
images = ["oven/bun:1.5.0-distroless"]
skills = ["csv", "report"]
```

What is left out is a sheet's own default for each, and 512 MiB, 1 CPU, 24 hours
of CPU, 4 cells, no network, program, image or skill for all. The names of images and
skills become digests before the owner sees the rules, so another version of one is
outside them. A model is listed with its server, as
`models = ["qwen2.5:7b http://127.0.0.1:11434"]`. One whose server is not on this
computer is always asked, since what is said to it leaves. A group that starts with
no model gets none later: what its cells reach is a total, as its network.

A resolved sheet is **within** the rules when each of its lines is. Then the cell
is made, with a record in the audit log. If not, there is a card with only the
lines that are not, and which skill asks for each.

- **Yes, this time** makes that sheet and no other, once.
- **Yes, always** changes the rule. It asks for the second confirmation of
  `add-web-models` (D2) and shows the rule before and after.
- **No** is remembered: the same difference in that group is not asked again for
  a day, and the agent is told so.
- At most 8 cards wait in a group, 24 hours each. Meanwhile the rest goes on.

**Always asked, as the rules have no word for it**: a key or a login; a file or
folder of the owner, unless it was given by them to this group; a model that is
charged or is not on this computer; a volume that is there already; publishing a
port; fetching an image; deleting what the group did not make. A rule file with a
line for one of these is refused like any unknown line.

**Files and network together** always ask, even if the rules allow each: it is
the one way for the owner's files to leave. The card says that in one sentence. A
model not on this computer counts as network.

## D6. Skills

A folder in the open Agent Skills format, plus one file of ours:

```
csv/
  SKILL.md      name, description, instructions
  rhizo.toml    version, what it asks for
  tools/        optional, small programs
```

- **`rhizo.toml` asks**: a program, memory, network, files to write, more CPU. The
  sheet of the cell has to give it. If it does not, the page says which skill
  lacks what, and nothing is given on its own.
- **Its version is its digest**, over the names and contents of all its files. Any
  change, one letter of the instructions included, is another skill: the rules do
  not have it, so there is a card, with what changed in permissions and in text.
- **Bounds**: 4 a cell, 200 characters of description, 4 KiB of instructions,
  256 KiB in all, no links.
- **For small models**: the agent's first message has the names and descriptions
  only, some 200 tokens for four. A tool, `read_skill`, gives the instructions.
  4 KiB are some 1,300 tokens, which matters with the 4,096 that Ollama gives by
  default on cards under 24 GiB.
- **They are copied into the cell** and it may change its copy: nobody else has it.

**What a skill's permissions are not**: a wall between skills. In one cell, all of
them can do what the cell can. So the card gives the permissions of the cell, and
beside each the skills that ask for it. Two skills that must not mix go in two
cells.

The first ones, all without network: `csv` (read, sum and group), `report` (write
a Markdown or HTML file), `text` (extract and compare), and `json`. Which of them
help a 7B model at all is to try, with and without, before they are kept.

## D7. The card

Drawn by the server from the resolved sheet: program, memory, CPU, network, files,
model, skills, children, end. Red for what is outside the rules. The agent's words
appear once, under "what the agent says", as text, with the same treatment as any
line of a cell (`add-web-chat`, D7).

The answer carries the digest that was shown and is accepted only from a session
of this computer. The same card, by `rhizo approvals` and `rhizo approve`, for who
has no browser.

The form is the card with fields. It makes a cell without any model, and is what
one falls back to when the model does not manage.

## D8. The designer

The agent of `rhizo chat` with one tool, `propose(sheet)`. No other tool, no files,
no network but its model. It gets the list of programs and images by name, and
later of models and skills, for the agents that a sheet can have (`[model]`). It never gives a digest: `rhizo` resolves names.

The tool is a line that its cell prints, `\x1epropose` and the sheet in JSON, and
the line that `rhizo` writes back. `rhizo` looks up a name of its only in the lists
it gave, and leaves out files and skills: what it answers must not tell a cell what
there is on the computer.

`rhizo` answers with what is wrong, in words. A sheet with nothing wrong, or the
third that is wrong with why, is shown in the conversation with a button that opens
the form filled in with it, and the next is looked at after the next message. A
line that looks like a proposal in an answer is worth the same as one: it is a
proposal, and grants nothing.

Whether a 7B model fills in eight fields well is to try, on the owner's computer:
20 requests, how many sheets are right the first time, and after correcting. Under
15 of 20, the form asks and the model only suggests.

## D9. Builder and tester

- **The builder** prepares files and small programs in its own cell, without
  network. It gets the sheet and names of columns or kinds of files, never the
  owner's data nor a key.
- **The tester** writes checks from the sheet **before** it sees what the builder
  made: a command, its input, and the exact exit code and text or file expected.
- **`rhizo` runs them**, in a cell with low limits and made-up data, and compares.
  A model's opinion is never a result.
- A failure goes back to the builder, three times at most, then to the owner.
- **As built (5.1): `rhizo test SHEET CHECKS`.** The checks are a file of their own, so
  the sheet that is approved is the one that was tested, and whoever writes them
  needs no more than the sheet. Each check runs in a new cell with the sheet's
  program, skills and limits, no network, and a time of its own that the kernel
  holds. The sheet's files are not read: each needs made-up data in its place, or
  nothing runs. The exit code is compared, and all that is printed if the check says
  it. A file that the program writes is compared later (5.1b).
- **A file that a check expects (5.1b).** The host reads only the files of a cell that
  runs (D8 of `add-web-chat`), and a program often writes its file last and ends. So the
  check's cell gets, as its first process, a small one of ours that starts the program,
  gives its exit code and stays until `rhizo` has read the files. No files of ended cells
  are kept by the kernel for this: they would hold memory that nobody asked for.
- **As built (5.2a): `rhizo write SHEET CHECKS`.** The sheet is whole and does not
  change: the program is the one of its files that is not beside it yet. If there are
  no checks, an agent writes them from the sheet's words, and they are kept in a file
  before the other agent starts. That one is told the first check, since nobody guesses
  an exact text, and of the others only what failed. What it gives is run by `rhizo`,
  as `rhizo test` does, three times at most, and kept only if every check passes; no
  file is written over. Each agent is a cell with one tool and its model alone, which
  the kernel ends within an hour. A text in a check without its last end of line gets
  one: it is what a program prints, and small models leave it out.
- **As built (5.2b), on the page.** The designer may say in `write` where a program goes
  that is still to be written. Its sheet is looked at first, without it: one for a group
  has to be within the rules, and any has at most 512 MiB and 2 CPUs, as the program is
  tried before its owner says yes to anything. The two agents do as in 5.2a, and the
  conversation has how it goes, the checks and the program. The sheet comes then with
  the program as a file; if none passed, without it and with why.
- The program is kept in the VM's state folder under its digest, and only once its
  checks passed. A file there with that digest is not one of the owner's: a group
  within whose rules the rest is gets its cell without asking. Any other path or bytes
  is a file of the owner's as before. An agent cannot name a file at all.
- In a group the program is tried in children of the group's cell, so its totals hold
  for them too, and the summary counts the checks that passed and that failed.
- The program's own file is read by a test, not made up: the checks name it in `uses`.
  An agent cannot say it: `rhizo` writes that line.
- Files go one way: builder, test cell, new cell. Nothing from a cell that has seen
  the owner's data goes to a builder or a tester.

One model on one card answers in turns, so three agents are slower than one and
not cleverer. That is why the designer comes first and alone.

## D10. Unused cells, the end and the summary

**Unused** is no message and less than 1 % of a CPU for the time in the sheet, by
`stats`. A program that polls is never unused, so there is always `ends`: the
kernel's deadline, which holds with no `rhizo web` running. It counts only the time
a cell is not suspended. So `rhizo web` also ends by the clock the cells suspended
for longer than that, after saying it on the page; what is not running costs only
the memory it holds.

`rhizo web` does this work. When it ends, the cells go on within their limits and
nothing new is made. **Considered: the gate**, which is always there. It reads what
cells send and holds keys; making cells must not be in the same process.

**The summary** of a group since its start: cells made and ended, the answers to
its cards, and the memory and CPU time of the cells there now; tokens come once the
model gate counts them, and checks passed and failed with 5.2. From the audit log and `stats`,
not from what an agent says. What cells that ended used is in neither, so the
summary says that its figures are of those there.

**As built (4.3).** `rhizo` notes the times of each cell it makes from a sheet in a
file that goes with its VM, which `rhizo web` reads, so cells of `rhizo create` are kept too.
Times are counted from when `rhizo web` first sees a cell; it looks every eighth of
the shortest `unused`, between 1 and 30 seconds. A cell suspended by hand is ended
after the same time as one suspended here.

## D11. Keeping one that works

Keeps what the form had and the programs that agents wrote for it, by a name.
**Not the cell's memory**: a snapshot has the data, the conversation and what the
gate gave it. A new cell from it starts clean.

- **As built (6.1).** "Keep it", beside "Make it", keeps the sheet whose card one sees,
  in `kept/` of the VM's state folder, which outlives the VM. A program that agents
  wrote is copied there under its digest and stays none of the owner's files; of
  those, only where they are is kept, and they are read and shown again each time.
- One is used by filling the form in with it, so its card is seen, or its group's
  rules are asked, as for any other. Two have not the same name: to change one is to
  keep it under another name, or to forget the first.
- As a skill for an agent, which this design wanted first, it waits until an agent
  made from a sheet has tools that run a program: today none could use it.

## D12. Risks

| Risk | What holds | What is left |
|---|---|---|
| A file or a page tells the agent to do something else | It can only propose; the kernel holds the cell | It can spoil its own cell's work |
| The owner's data leaves | No network by default; files and network together always ask | A yes to that card |
| Tired of cards, one says yes to all | Only differences; a no is remembered; at most 8 | It is a person |
| A skill asks for little and its text does harm | Its digest; what changed is shown; ours only | Third parties: who signs, who reviews, how one is withdrawn. A design of its own, before step 7 |
| A mistake in `rhizo` | The group's totals and network, in the kernel | The page's server can command every cell (`add-web-chat`) |
| A small model gets it wrong | The form; exact checks | Slow |
| Memory set aside and not used | Said before | A VM of the size of its groups |

## D13. Order, and what can go ahead

| Step | Needs | Can start before |
|---|---|---|
| 1. The sheet, `rhizo create FILE`, skills | nothing | all of it |
| 2. The card and the form | 1; `add-web-models` 1.2; for skills with code, B of `add-chat-tools` | drawing it, with the pretend server |
| 3. By talking | 2; the gate | the trial of D8, by hand |
| 4. Rules for a group | 2 | the check of a sheet against rules, with 1 |
| 5. Builder and tester | 4; reading files (`add-web-chat`, 6.1) | - |
| 6. Keeping one | 5 | - |
| 7. Third parties | 6, and its own design | - |

Nobody new works on it. In the web's line it goes after choosing the model. What
waits for it there: several ideas, Stop, the files and entry from the local network
(`add-web-chat`, 4 to 6, but for deleting tasks, which goes before, and 6.1, which
step 5 needs).
