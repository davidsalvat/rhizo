# Design

## Measured

Both programs, from the packages their makers publish for Linux x86_64, started
on Linux with no network and an empty home, on 2026-12-31. Nobody signed in, so
nothing here says how an answer goes.

| | Claude Code 2.1.358 | Copilot CLI 1.0.129 |
|---|---|---|
| The program, one file | 326,460,080 bytes | 258,296,096 bytes |
| Libraries | glibc | glibc, `libstdc++`, `libgcc_s` |
| Threads and processes begun | 19 | 59 |
| Memory of its own / resident, highest seen | 28 / 142 MiB | 41 / 232 MiB |
| Programs it starts for itself | itself, as `rg` | `gsettings` and `lxc-ls`, if there |
| Calls Rhizo does not have | `vfork`, `wait4`, `getrusage`, `inotify_*`, `link`, `pidfd_open`, `setsid`, `statfs` | `wait4`, `pidfd_open`, `statfs` |

Of the calls Rhizo has, some may lack an option they use: that is looked for
when they run (task 1.1). Copilot CLI also tries `io_uring_enter`. It is not
known here whether each does without what is missing. The memory is of a start,
not of work: Claude Code's page asks for a computer with
[4 GB](https://code.claude.com/docs/en/setup).

## D1. What the makers allow

Read on their pages on 2026-12-31. This is a reading, not legal advice.

**Claude Code** ([legal page](https://code.claude.com/docs/en/legal-and-compliance)):

- A person may sign in to the unmodified program with their own subscription.
- Another developer may not offer the sign-in of Claude in their application,
  send requests with a plan's credentials for their users, nor "collect, store,
  or intermediate" credentials or session tokens. The sign-in completes through
  Anthropic's own flow.
- Preinstalling or running it in a product or service needs the maker's
  commercial terms. Its name may be said in plain text; no logo.
- A plan's limits assume ordinary, individual use.

**Copilot CLI** ([licence](https://github.com/github/copilot-cli/blob/main/LICENSE.md)):

- It may be installed and run, and redistributed unmodified as part of
  something larger. It may not be modified.
- Its [sign-in](https://docs.github.com/en/copilot/how-tos/copilot-cli/set-up-copilot-cli/authenticate-copilot-cli)
  has a flow with a code, for computers without a browser.

So, for both, the stricter of the two:

1. **Rhizo carries neither program.** The person installs it with the maker's
   own command. Rhizo gives a recipe and never downloads it by itself.
2. **The program is not changed**, nor is a way to sign in taken from it.
3. **Rhizo never reads, keeps, sends or fills in a sign-in.**
4. The page names them in plain text, without their logos, and does not say or
   suggest that their makers have to do with Rhizo.
5. **One person's plan serves that person.** Such a task is begun and used only
   by who administers (`add-web-models` D2), from this computer. Someone who
   comes in from the local network sees that it is there and cannot write to it.

**What the pages do not settle**: whether a person who drives their own program
from a page like this one, on their own computer, is the "ordinary use" of a
plan. The program has a documented mode for it (D2). Whoever offers Rhizo to
others with this inside has to ask Anthropic. It is the first open question.

## D2. How it is spoken to

Neither needs a terminal: both answer one message and end, writing a JSON object
per line.

| | Claude Code | Copilot CLI |
|---|---|---|
| One message | [`claude -p`](https://code.claude.com/docs/en/headless) | [`copilot -p`](https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference) |
| Lines, with the words as they come | `--output-format stream-json --verbose --include-partial-messages` | `--output-format json` |
| The same conversation again | `--resume <id>` | `--session-id <id>` |
| No updates by itself | `DISABLE_UPDATES=1` | `--no-auto-update` |

**The program runs once per message.** A small program of ours, `courier`
(`cells`, `no_std`), leads the cell. It takes the page's messages as
`cells/chat` does, starts the maker's program with each, and turns its lines
into the lines the page already reads. So:

- The page and `rhizo chat` change nothing to show such a task.
- What is hostile is read inside the cell: the host gets the same bounded lines
  as from any agent, and treats them as such.
- **Between two messages no process holds the sign-in in its memory** (D5).
- It costs one start per message, not measured yet: without a network or a
  sign-in the time to the first word says nothing. Task 1.1 measures it.

`claude --bare` starts faster and is not used: it does not use the plan's
sign-in, by its page. That page also says it will become the default of `-p`,
so the recipe pins a version and task 1.1 looks at this again.

Copilot CLI also speaks an [open protocol](https://docs.github.com/en/copilot/reference/copilot-cli-reference/acp-server)
(ACP), in public preview. One process would stay for the whole conversation, with
the sign-in in its memory. Not now.

**Permissions.** With nobody to ask, these programs refuse what needs a
permission. The cell is the limit here, not their questions, so they run with
their own options that allow all tools. The page says so once: "it can do
anything inside its cell".

## D3. Where the program is

A cell's files hold 256 MiB (`files`). Claude Code alone does not fit; Copilot
CLI would leave 9 MiB for the libraries, `git` and the work.

| Way | For | Against |
|---|---|---|
| **A volume, read-only, with programs started from it** | No bound to raise; one copy on disk and one of each page in memory for all the tasks; it outlives the VM | `mmap` and `execve` of a volume's files are not there (left out by `add-volumes`) |
| Raise the bound of a cell's files | Nothing new to build | All of it in memory, some 400 MiB per VM, and in every saved file |
| An image larger than the bound, loaded once | Copies share it | The same memory; the loader's bounds are part of its safety |

**Recommended: the first.** It is work in `rhizo-fs` and the kernel's page
cache, of another lane, with its own change; it is worth it beyond this one, for
any large program. This change does not begin its code before.

The volume is filled by a cell of the person's, with the maker's installer or
from the maker's package, by the recipe in `docs/`. That cell reaches what the
install needs and holds no sign-in. Tasks get the volume with the right to read.
A new version is a new volume, so that a task never changes program under way.

## D4. Signing in: once

The owner signs in **once for each program**, and every task of that program,
present and later, is signed in. From a terminal:

    rhizo agent sign-in claude

It starts the maker's own command, `claude auth login`, in a cell of its own
with the volume of D5, and joins the terminal to it, as `rhizo attach` does. It
was tried without a terminal: it writes an address to open and waits for a code.
`copilot login --device-code` shows a code to type at GitHub. The person opens
the address in their own browser and types the code in the terminal. That cell
then ends.

- **Again only when the maker ends the sign-in.** Claude's
  [ends on a date](https://code.claude.com/docs/en/authentication#check-when-a-stored-login-ends)
  that using it does not move, and the program says it near the time. The tasks
  then show "signed out", with the same command.
- **Not on the page.** It says that the program is not signed in, and the command
  to type. A box for the code would make Rhizo's page a step of the maker's
  sign-in (D1), and leave the code where a page's faults could show it.
- Nothing of it is recorded: the audit log says that a sign-in began and ended,
  for which program, and no text of it. The output of that command goes to that
  terminal only, never to the page nor to the output the server keeps.
- `rhizo web` never says who is signed in. It knows only whether the last
  message was refused for lack of a sign-in, from the program's own answer.
- `rhizo agent sign-out claude` runs the program's own command, which ends it for
  every task.

Without a keyring, Copilot CLI asks before it keeps the token in a plain file.
The person answers in the terminal; Rhizo does not answer for them.

The sign-in that the person may have in `~/.claude` of their computer is not
used: it belongs to another program's files (D1), and `rhizo` would have to read
it. So the first time there is one sign-in more, in Rhizo.

A token by environment variable (`CLAUDE_CODE_OAUTH_TOKEN`,
`COPILOT_GITHUB_TOKEN`) is not offered: it would pass through Rhizo's arguments
or files, and be in the memory of every process.

## D5. Where the sign-in is, and what happens to it

On **one small volume for each program**, `claude-sign-in`, which each of its
tasks may read and write: the program renews its sign-in as it works, and what
one task renews the others read, as several sessions on one computer do.
A volume's contents never enter a snapshot (`volumes`).

**Only the sign-in is shared.** Conversations and settings are in the files of
each task: settings can carry commands to run, so with shared ones a task led
astray by a text could run commands in all the others. The program keeps its
sign-in in a file of its configuration directory, `.credentials.json`
([its page](https://code.claude.com/docs/en/authentication#credential-management)),
and has no option to put it elsewhere. So each task has its own
`CLAUDE_CONFIG_DIR`, where that name is a symbolic link into the volume.

| What is done | The sign-in | The conversation |
|---|---|---|
| A new task | There already | New |
| The cell sleeps and wakes, or the VM restarts | Stays in the volume | Goes on |
| The task is copied (`fork`) | The copy is given the volume as its source has it: **nobody signs in again** | Goes on in both, apart |
| The cell is saved to a file | Not in the file. While a message is being answered the save is refused: a running process has the token in its memory | In the file |
| The file is loaded elsewhere | No volume, so signed out until its owner signs in there | Goes on |
| The task is deleted | Stays, for the others | Removed |

**What task 1.1 has to show, before anything else is built:**

1. The program follows that link when it reads and when it renews. If it writes a
   new file in place of the link, the token would be in the task's files, and so
   in its snapshots. Then the whole directory goes to the volume, one for all the
   tasks; they are started without the settings kept in it
   (`--setting-sources`), and the page says that tasks of that program can read
   each other's conversations. What does not hold that way is not built.
2. Two tasks that renew at once do not end each other's sign-in. The kernel has
   no file locks (`linux-abi`); if the program needs one, the messages of its
   tasks begin one at a time while a renewal is due.

**What this does not protect from.** The agent runs in the same cell as its
sign-in, as the same user, and its processes share their files. Text it reads (a
page, a repository) can lead it to read the token, copy it into the work's files
or send it to a place it reaches. Nothing in Rhizo can tell that copy from any
other text: it would be in snapshots and copies too. What holds is D6: where the
cell can send it. A task could also spoil the shared sign-in, and all would have
to sign in again. It is the same on any computer where these programs run, with
a narrower way out here. The page and the guide say it.

On the host, the volume is in the store's file, mode 0600, not encrypted:
whoever reads the person's files reads it, as they read `~/.claude` today.

## D6. What the cell reaches

An egress policy of Rhizo names addresses, and these services have names whose
addresses change. Both programs use a proxy given in `HTTPS_PROXY`
([Claude Code](https://code.claude.com/docs/en/network-config),
[Copilot](https://docs.github.com/en/copilot/concepts/security-governance-and-network-settings/network-settings)).

**The gate gets a door for names.** The cell reaches the gate and nothing else,
as every agent's does; the door takes `CONNECT name:443` with the secret of that
task, and opens the connection if the name is in the task's list.

- The content is encrypted from the program to its maker: the gate sees a name
  and a number of bytes. **It never holds the sign-in**, and no certificate is
  added to the cell.
- The name is resolved on the host. An address of this computer, the local
  network or any other that is not public is refused, whatever the name.
- Bounded: connections per task, time without a byte, length of the request.
- No other port, no plain HTTP, and no name with a wildcard but the one below.

| | To work | To sign in |
|---|---|---|
| [Claude Code](https://code.claude.com/docs/en/network-config#network-access-requirements) | `api.anthropic.com`, `platform.claude.com` | the same, and `claude.ai` in the person's browser |
| [Copilot CLI](https://docs.github.com/en/copilot/reference/copilot-allowlist-reference) | `api.github.com`, `*.githubcopilot.com` | `github.com` |

The makers' other names (telemetry, reports of errors, updates) are left out,
and the programs' own variables to turn them off are set. If one does not work
without a name, task 1.1 finds it and this table changes.

**A name is not an account.** `api.github.com` is all of GitHub's API: a token of
somebody else's can write there. The list makes the way out narrow, not shut.

More names for the work itself (a package index, a repository) are the person's
choice for each task, and the page says next to them that the sign-in is in that
cell. None is given by default. So by default `git push` does not work, and
files reach the cell and leave it as in any task (`add-web-chat`).

## D7. What the page shows

- When a task is made, beside the models: "Claude Code" and "GitHub Copilot
  CLI", if a volume with the program is there; if not, a line to the guide.
- Before the first message, once per task and written in the audit log: **the
  conversation and the files the agent reads leave this computer, and use up
  your plan**.
- The model, its limits and what is left of the plan are the program's: the page
  has no choice of model for such a task, and **no limit of spending**, since
  neither says before a message what it will use. What the program itself says it
  used is shown as its words.
- The gate counts messages and bytes, not tokens: it does not read them.

## D8. What it waits for

| What | Where | Why |
|---|---|---|
| Several processes in a cell, `vfork`, `wait4`, `setsid` | `add-cell-processes` 6.1 to 6.3 | Both start others, and `courier` starts them |
| `--procs`, and suspending and copying such a cell | `add-cell-processes` 7.1, 8.1 | Tasks sleep and are copied |
| Programs started from a volume | a change to be written (D3) | They do not fit in a cell |
| `getrusage`, `inotify_*`, `link`, `pidfd_open`, `statfs` | found by task 1.1: only what they do not do without | |
| The gate for every agent | `add-web-models` 1.1 | The door is in it |

## Considered

- **The program on the host**, with its own sandbox: simpler, works today, and
  it runs as the person, with their files. It is what Rhizo exists to avoid.
- **The gate signs in and adds the token** to requests, so that the cell never
  has it: the best for safety, and just what the makers forbid (D1).
- **Copying the sign-in the person already has** in `~/.claude`: the same, and
  taken from another program's files.
- **A terminal in the page**: it would show the programs as they are, and needs
  terminals in the kernel. Another change, if it is wanted.
- **Orca's way** (MIT): it runs the real program on the person's computer, signed
  in once for all its sessions. The same here, in cells.
- **A sign-in for each task**: a copy would have to sign in again, and each token
  is of the same account, so it protects little more.

## Risks

- **The makers change** their terms, their lines or their options. The version is
  pinned, `courier` answers "I do not understand this program" and ends the
  message, and nobody but who installed it is affected.
- **They may not run** for something not seen here. Task 1.1 is first, and decides
  whether the rest is worth doing.
- **The door is a new way out for a cell**, in the process that holds the models'
  paths. Its review is whole.

## Decided by the owner

- **Claude Code first**, Copilot CLI after it (2026-12-31). Copilot CLI misses
  fewer calls and its licence is wider; Claude Code is documented better for
  this use.
- **One sign-in for all the tasks of a program**, with its own command, and not
  one for each task (2026-12-31; D4, D5).

## Decided by the coordinator

- **Programs started from a volume** (D3) are worth a change of their own, in the
  lane of images, after `add-cell-processes` 6 to 8.

## Open questions

For the owner:

1. Anthropic's pages allow signing in to the unmodified program, and do not name
   the case of a page that drives it (D1). For your own use, on your own
   computer, does this reading do for you, or do you want to ask them first?
