# Design

## Context

`rhizo web` holds the control socket, so **a hole in it is a hole in every
cell of the VM**, and past them in what the host lets that socket do. The page
shows text from cells and models, which are hostile. Any page open in the same
browser can send requests to 127.0.0.1. On a network, anybody there can.

What helps already: the deny floor keeps cells from the host's addresses
(`cli/src/floor.rs`), and published ports are on 127.0.0.2 by default
(`publish-ports`, D2).

## D1. One session, two faces

`cli/src/chat/session.rs` starts, forks, suspends and ends agents, and makes
events of the kernel's messages: a line, a turn's end with its times, an end.
It prints nothing and reads no keyboard. `rhizo chat` prints the events. What
only the page has is in `cli/src/web/tasks.rs`: the messages that wait, the
calls told apart, what was said, and each change as the browsers get it.

An agent reads a message up to its first newline, so those within a message
of the page go as carriage returns, which it sends on to the model as they are.

As in the terminal, a message sent during a turn waits for its end and says
so (at most 16 wait on a branch). A fork, a suspend and a look at the files
wait too. Ending does not: it is the way out of a model that does not answer.

The web side has a thread and a connection to the server per branch, as
`rhizo attach` has, and a connection per command, as a command typed has. So a
slow suspend holds nobody else.

**Considered: the web server running `rhizo chat`** and reading its output. It
would parse text made for people, and one process talks to one branch.

**What is a tool call?** The agent's own lines (`  [tool] NAME`), read once,
by the server. A model can write such a line in its answer. The page shows
what the cell printed, not a proof of what it did, and a marker of another
form would change nothing: the cell writes that too. What ends a turn is
another line of the agent's, which no answer nor name a model chose can make:
the agents take its first character out of both.

## D2. What the page does

The owner's words: do not make the user fork, suspend and end. So the page
has **tasks**. A task is one conversation, named by its first message. A new
one is an empty box. The machine's words stay in the terminal, whose commands
do not change.

| The user | The session |
|---|---|
| writes in a new task | starts an agent's cell |
| "Try several ideas", and writes 2 to 6 | forks the task's cell once per idea and gives each copy its own |
| "Use this one" | the task goes on in that copy; the others are set aside |
| "Bring back" | an idea set aside is a task again |
| "Stop" | goes back to before the message (below) |
| "Delete task", after a question | ends its cells, those set aside included |

A green dot says that a task has an answer this browser has not shown, and a
ring that it works. "New task" is there if `rhizo web` got `--llm` and `--model`; nobody
can name another endpoint from the page. A task whose cell was suspended from
a terminal is resumed by its next message.

An agent opened with `rhizo web CELL` may be in the middle of an answer, which
the kernel does not know. The rest of it is then under the first message, whose
time ends with it, and the answer to that message comes after, with no time of
its own and no green dot. No message is lost, and all is in step again once the
agent has nothing left to answer.

**A full VM.** The kernel sets the memory limit of each agent aside when it
starts (32 MiB without tools, 64 with), so a VM of the usual size takes some
ten to thirty tasks. When a start is refused the session asks `stats`: less
free than the limit means a full VM, whatever the refusal's words. No agent
was there, so none has "ended": the task keeps its messages and says why it
waits, how to make room and "Try again". So it does for any other reason a
start fails. It does not start by itself when a task is deleted, as its user
may want the room for another. A message written there tries again too.

"Delete task" is the page's way to give memory back. A task deleted while its
agent starts has that agent ended as soon as it is there. Numbers go up for as
long as `rhizo web` runs, so what comes late for a deleted task finds nobody.

**Stop.** A turn cannot be interrupted, so the way out of one is another cell.
`rhizo web` forks the cell before each message it gives it, and ends that copy
when the turn ends. Stop ends the stuck cell instead, and the task goes on in
the copy: its files and memory are those from before the message, which comes
back to the box. The messages that waited are shown as not sent, each with its
way to send it again, and what the stopped turn said stays, under words that
the agent knows nothing of it. What the turn did outside the cell (a volume,
the network, the model's quota) stays done, and the page says so. The copy
opens its connection to the model and its Python module again, as every fork
does, so what snippets kept in the module, variables and files, is gone, which
the page says too. `rhizo chat` makes no copies.

With no room for the copy the message goes all the same, and the page says
that this answer can only be deleted. A task that starts goes before a way to stop
another: when it finds the VM full, the copies are ended and it is tried once
more. One that is woken needs none of this: a suspended cell keeps its limit. An agent
whose tools run in a cell of their own (`--tools bun`) is copied with that cell
(D4 of `add-chat-tools`), so there the variables and files of its snippets come
back too, and are in each idea. That sets aside 160 MiB while it answers, and
128 more for a moment, and takes 3 ms with KVM (D9 there). Fetching Bun is
asked for at the terminal of `rhizo web`, as `rhizo chat` does, before the page
is served: the page never asks for it. A new task
takes the place of such a copy as of any other. The VM of 1024 MiB that `rhizo`
names for Bun has room for a task and its copy, not for two ideas: the page
says that a larger one has.

A copy is forgotten once it ended, so `rhizo ps` lists none, but the audit log
has its start and its end; the summary of a group counts none. The copy of an
agent made from a sheet is a cell of its group while the answer lasts, within
the group's rules, and when Stop goes back to it, it is suspended and ended
after the times of that sheet. `rhizo web` ended in the middle of an answer leaves
that answer's copy with the agent, as cells that `rhizo ps` lists.

Measured in QEMU without KVM, in a VM of 512 MiB: a copy takes 0.4 to 1 ms
(the first of a VM 5 to 9), for an agent, for one after 61 turns, for one
with 17 MiB in its Python module and for a cell with 40 MiB touched. An
agent's copy counts 0.2 MiB, but the kernel sets its memory limit aside, as for every
cell: 32 MiB for an agent without tools and 64 for one with them. So a task
takes twice as much while it answers.

**Considered: the copy asleep in a file of the host**, which takes no memory of
the VM. It took 70 to 105 ms for each message, and a file with the
conversation. **Considered: a sleeping copy that gives its limit back**, and
is woken if the limit fits again. It is work in the kernel, for when tasks
that answer at once are short of memory.

**Ideas.** Each is a task of its own, under the one it is of, with a copy of
what was said there; what Python snippets kept is not in it, as after Stop.
They are tried from a task that is idle, all at once or none, and what is
written to it meanwhile waits. From an idea no others are tried until one is
gone on with. "Use this one" gives that idea the name and the place of the
task. The task it was tried from is set aside with the others, as "(before the
ideas)". An agent that only proposes cells has no ideas.

**Set aside** is only not in the list: the task that went on names them, and
they can be read. An idle cell waits for its input and shares its memory with
its origin, but its limit stays set aside. At most 16 are kept. The oldest
ends to make room for another, or when the kernel has no memory for a fork or a
start. Then the server counts what is free, what the copies for Stop have set
aside and what these have, ends as many as that takes, in this order and the
oldest first, and tries once more. If all would not be enough it ends none. A
copy for Stop ends none either. The page says before "Use this one" that they can go.

**Copies have one model** (`add-web-models`, D1). Changing it changes it for
all, those set aside too, so the page names them first, and it is refused while
one answers. All count as users when a model is unloaded.

**From a terminal** a cell may be suspended or resumed: the server looks every
two seconds, and a message wakes one that is suspended.

**Considered: suspending tasks nobody uses.** The kernel already parks a cell
that waits (`park-idle-cells`), and a snapshot copies its memory. It would add
a state and a wait, and may take more memory than it gives back.

**Two modes.** Comfortable shows one thing at a time with room around it;
compact shows tasks, conversation and changes at once, with single-key
shortcuts that never work while one types. Both are the same parts with other
measures. Compact means less room between things, never smaller text: what one
reads has the same size in both (15 pixels), nothing is under 13, and a line of
the conversation takes some 100 characters at most, however wide the screen.
There a person's messages are bands, so that one finds where each answer starts.

**A narrow page** (under 48 rem, as a phone) shows the tasks or one of them,
with a bar that goes from one to the other and says that there is an answer.
An answer behind the list is not taken for shown. Nothing is wider than 320
pixels but what scrolls by itself.

**By keyboard** the list is one stop of the Tab key, in both modes, and arrows
move in it: with 256 tasks the box would be 256 stops away.

**It must feel immediate.** The first state comes with the event stream's first
line. A task's conversation is asked for when the pointer is over it, and kept.
A shape of what comes shows only after 0.15 s. A message is drawn before the
server has it, and says so with a way to send it again if it does not arrive. A
new task is shown as one from its first message on, before the server has given
it a number. What an agent is doing is its real step and the seconds it takes,
never an invented bar. What one sends is always seen: the conversation goes
down to it. An answer that arrives moves nobody who reads above. Movement takes
0.12 to 0.22 s, and none where the system asks for less. A draft stays with its
task.

**One line for the work.** Thoughts and steps that follow each other are one
folded line: it says what the agent does now, and then how long it worked, its
steps and how many failed. Open, it has each in its order, with what it was
given apart from what came of it. A step failed if its result starts as the
agent's tools start an error. What the agent itself says of an answer, that
the model failed or reached its limit, is a notice and no part of the text. A
model can write the same words, and is then shown the same: it says no more
there than it can in its answer. An error of the model's server is said in
words, taken from its answer; that is there for who opens it. The agent has
forgotten a message whose answer failed, so it can be sent again from there.

**Many pages.** A browser opens 6 connections to one server, for all its
pages, and a page needs one for its events. So a page that nobody sees ends
its stream and looks once in 15 seconds, for the count of answers in its
title.

**Colour**: neutral greys, and one green for what deserves the eye: the task one
is in, one's own messages in the compact mode, the marks of a list, send,
working, a new answer, an added line and the keyboard's focus. Ten
colours are named, in light and dark; no other is in the page.

The server gives the page eight commands and no more: new, say, ideas, use,
bring back, stop, delete, and end a session. Each names a task of this
session, and any other cell is refused. That bounds the page, not somebody who
breaks the server's code.

**Considered: a scope.** `rhizo scope` limits a client to one cell's subtree.
A conversation is a root and its forks are its siblings, so there is no such
subtree. A cell made to hold them all would change what `rhizo chat` makes.

What was said is kept in memory: at most 1 MiB a task and 64 MiB in all, the
oldest dropped first, and the page says so. It goes when `rhizo web` ends. The
cells go on and the agent remembers, and `rhizo web N` talks to it again with
an empty page. Keeping it on the disk is the next change.

## D3. HTTP

HTTP/1.1, one request per connection, a thread for each, written here as the
package proxy's is. The page is a few files inside the executable (D10). `GET
/events` sends the whole state and then each change, one JSON object a line;
`GET /task` and `GET /files` read; `POST /enter` and `POST /do` are all that
changes anything. A browser that reads too slowly is cut off and gets the whole state
when it connects again: the last 4 MiB of changes are kept once for all, and
each stream only knows how far it is. It holds no lock while it waits or
writes, so a stuck browser holds up nobody.

A browser that went is noticed by writing to it. So a stream with nothing to
say sends an empty line every second, and pages closed or reloaded give their
places back within two.

Bounds: a head of 16 KiB, a body of 128 KiB (a message of 64 KiB, escaped), 10
seconds for the TLS handshake and the request, 32 connections that have not
shown a session, and 64 that have. The two are counted apart, so strangers
cannot take the places of those inside. Every request begins as a stranger's,
so one more than the 32 closes the oldest of them instead of being refused:
connections that say nothing cannot keep out the request of somebody inside.
At most 64 sessions are open: one more ends the one unused for longest, and is
refused if all have a page open.

**Considered: a web framework** (`hyper`, `axum`). An asynchronous runtime and
tens of crates for five paths, in the program that holds the control socket.
**WebSocket** needs its own handshake and framing, and brings nothing one
stream and `POST` do not.

## D4. Getting in, on this computer

`rhizo web` prints `http://127.0.0.1:7446/#<secret>`, 128 random bits. What
follows `#` stays in the browser: it is in no request, no log, no `Referer`.
The script sends it in `POST /enter` and takes it out of the address bar. It
works **once**, as the browser's history may keep it; Enter in the terminal
prints a new link. `rhizo web` does not open the browser itself: other users of
the computer can read the arguments of its processes.

`/enter` answers with **two** secrets, and every request but the page's own
files needs both:

- a cookie, `HttpOnly` and `SameSite=Strict`, which no script reads;
- a token the script keeps in the page's storage and sends in a header.

The cookie alone is not enough. **Cookies and `SameSite` do not look at the
port** (RFC 6265, 8.5): any other server on 127.0.0.1, a cell's page published
there among them, is sent this cookie, and its requests count as the same
site. The page's storage belongs to the address with its port, and another
origin cannot send the header without a permission that is never given.

Also checked, before anything else is read: `Host` is exactly the address and
port served, or `localhost` and that port, and `Origin` on each `POST` is that
of the same `Host`. That stops a name of somebody else's that points here. No
`GET` changes anything.

`localhost` is there for a browser on a Windows whose WSL2 runs `rhizo web`:
that is the name by which Microsoft says it is reached, and 127.0.0.1 may not
work. No one else can have the name, as browsers take it for this machine
without asking a name server. A session is by the name it began with, and the
other does not take it. The link has the address, and the name when the kernel
says it is Microsoft's: over IPv6 another user's server could have the name.
None of this was tried on a Windows.

As `--publish` does, `rhizo web` refuses a port that an opening of the floor
lets cells reach, on 127.0.0.1 and with `--lan` alike.

## D5. Getting in, from the local network

`--lan ADDRESS` serves on that address **besides** 127.0.0.1, and on no other.
Each has its own way in: 127.0.0.1 the link, as without `--lan`, and the
network's address TLS and the password.

**Where a session came in is what it is.** One that entered at 127.0.0.1 is
**here**, and one that entered at the network's address is a **guest**. The
listener says which, never the visitor's address, `Host` or anything else in a
request: who opens the network's address on this very computer is a guest too.
Each listener answers only to its own name, in `Host` and in `Origin`, and what
opens one, link, password, cookie or token, opens nothing on the other.

- **The address** must be the host's and private: 10/8, 172.16/12, 192.168/16.
  Never "all". Without one, or with another, the message lists those it can be.
- **Who connects** must have a private address too, or the connection is
  closed before a byte is read. A router that forwards the port shows the
  internet's addresses, and gets nothing. A tunnel or a proxy on another
  machine of the network does not show them: the guide says not to make one.
- **TLS always**, 1.2 or 1.3, by `rustls`, already here. The certificate is
  `rhizo web`'s own, for that address, valid a year. It and its key are in the
  state directory, mode 0600, and used again, so a browser is told once.
  `ring` has no key exchange that a quantum computer would not break: who
  records the network today could read the conversation the day there is one.
- **Checking it.** No authority signs it, so the browser warns. The terminal
  prints the certificate's SHA-256; the browser shows it from the warning. Who
  goes on without comparing may be giving the password to somebody in between.
- **The password** is made by `rhizo web` at each start, 80 random bits as four
  groups of four, and printed. It is never in a link. It is compared through
  its digest.
- **Tries**: 5 a minute from an address and 30 in all, then refused unread. A
  neighbour can use up the 30; those inside notice nothing.

On the network's side `/enter` takes the password alone. A link there, of this
start too, or no password at all, is a wrong password and counts as one.

**What is written of it.** The audit log and the terminal have each entry (the
address and the name), each wrong password (the address, never what was typed)
and each session ended. Those are 30 wrong ones a minute at most; that further
ones are refused is written once until a try is looked at again, so nobody
fills the log by trying. A connection from an address outside the ranges is
closed and only counted, and the count written once a minute at most.

The cookie is then also `Secure` and named `__Host-`, so no plain-HTTP server
on the same address can set it.

**A dependency: `rcgen`** 0.14 (MIT OR Apache-2.0) with `ring`, which is
already here, writes the certificate. It brings `yasna` and `time` with its
parts, all under MIT or Apache-2.0. Writing X.509 by hand is some 150 lines
nobody would check as well; calling `openssl` needs a program the host may not
have.

**Considered: an authority of its own**, installed on each device, and no more
warnings. Its key, on this host, could then sign any site for those devices.

**Considered: a password the owner chooses.** Easier to remember; weaker,
often used elsewhere, and kept on the disk (scrypt, already here).

## D6. Several people

All who enter share the tasks and see each other's messages, with the name
each typed on entering. That is all of every task, whoever began it: its name,
its conversation, its cards and its files. It is what sharing a conversation is
for, and hiding some would promise a wall between people that is not there: any
of them can have an agent say what it knows.

**A guest administers nothing.** It talks: it begins tasks
with the model of the arguments, writes in all, stops, tries ideas, goes on
with one, has a suspended cell go on, and deletes tasks. What makes, grants,
keeps, answers a card or takes away what is not a task is only for a session
that is here: `design`, `make`, `keep`, `forget`, `answer`, `start-group`,
`stop-group`, the models, and what only serves those (`choices`, `sheet`,
`groups`, `rules`, `summary`). One table has every command and who may ask it.
`/do` takes those for all and `/administer` the others, which it refuses to the
network before it reads what they are. A command without a row is none, for
anybody, and a test goes over the table with a guest's session.

The page lists the sessions (name, address, since when). One that is here ends
any, and a guest ends any guest's, but not one that is here: that would take
the administration away from the owner. A session ends by itself after 12 hours
without a request open, which an open page always has, and all end with
`rhizo web`. The terminal prints each entry, refusal and end.

What this **does not** protect from, said in the guide and `docs/security.md`:

- Whoever enters can read every conversation and its files, delete any task and
  use up the model's quota. They cannot make a cell, nor answer a card.
- A name is what somebody typed. The audit log says the host did it, not who.
- Ending a session keeps nobody out who still has the password. Only a new
  start does, as it makes a new one.
- What people type goes to the model, and to every tool the model calls.
- Somebody on the network can make the page slow or unreachable.

## D7. What a cell says is text

- The server writes out control characters and those that reorder text, with
  the function the terminal uses (`cli/src/screen.rs`), and sends JSON.
- React puts it in the page as text, and `dangerouslySetInnerHTML` is refused
  by the linter. What a tool printed and what a person wrote stay as they were
  written.
- The marks of a model's answer are shown: paragraphs, headings, bold, italics,
  code, lists, quotes, rules and tables. This design first left them out; the
  owner used the page with a real model, whose answers are full of them, and
  asked. The page reads them itself (`cli/page/src/marks.ts`) into elements of
  its own, with no class or attribute taken from the text but the number a list
  starts with. It knows no HTML, but for a `<br>` in a table's cell, and no
  images. **A link cannot be pressed**: it
  is its text and then its address, always seen, and kept apart so that text
  from right to left does not reorder it. Reading takes time in proportion to
  the text, whatever it is; lists and quotes go eight deep, and are text from
  there on. While an answer grows, only its last part is drawn again.
- **Formulas** are drawn by KaTeX (MIT; its fonts OFL-1.1): `\[…\]`, `$$…$$`,
  `\(…\)`, and `$…$` where it can be no money. Its HTML never enters the page:
  the tree it makes is built again of the page's elements, from closed lists of
  elements, attributes, styles and classes, and one thing that is in none shows
  the whole formula as it was written. So are one that cannot be read or has not
  ended, and one that defines, leads or loads. A formula has at most 4,000
  characters, 1,000 expansions, 10,000 elements and lengths of 50 em, is cut at
  its own box, and has the colours of the page. A text with more formulas than a
  browser draws in a second or two (some 40,000 characters of them) has them as
  written. Who listens to the page gets MathML. The fonts are files of the
  server, fetched when a formula needs them. *Considered:* Temml (MIT), which
  has MathML alone and no fonts: a third of the code, and what it draws is of
  another quality in each browser.
  *Considered for the rest:* `marked` or `react-markdown` (both MIT): code for HTML, links
  and extensions that would have to be turned off and kept so.
- `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src
  'self'; font-src 'self'; img-src blob:; connect-src 'self'; base-uri 'none';
  form-action 'none'; frame-ancestors 'none'; require-trusted-types-for 'script';
  trusted-types 'none'` (`img-src`: design D3 of `draw-answers`). With the last two the browser itself refuses `innerHTML`.
  React, Base UI's dialog and menu and Tailwind's one style sheet were tried
  under this policy in Chromium: no refusal. Also
  `nosniff`, `no-referrer`, `no-store`, and same-origin for resources and
  opener.
- What `rhizo` says has its own place and look, where no cell's text goes.

**The test that tries to break it** runs a real browser without a window on the
built page and the real server (Playwright's Chromium, when `RHIZO_BROWSER` is
set, as in CI), with a cell's output that holds tags, scripts, event handlers,
`javascript:` links, JSON and header breaks; from section 6 on, names of files
too. It reads the page the browser built:
the text is there, no element is new, and a listener beside it got no request.
Hostile text in marks is put beside harmless text with the same ones: both give
the same elements, none of which leads or loads anything.

**A cell that prints without end.** The page keeps the last 256 KiB of a task,
where the server keeps 1 MiB, and says that what was said first is not kept. It
draws at most 20 times a second and holds nothing of tasks not opened, which it
asks for when they are. So its box goes on taking messages.

## D8. The files, and the request they need

The control protocol can write a file into a cell and not read one. Two
requests, answered for a running cell:

- `files`: the names, kinds and sizes in one directory, in parts;
- `read-file`: up to 64 KiB of a regular file from an offset.

Neither follows a link nor opens a pipe or a device, nor takes long whatever
the cell holds. They send a cell's contents to the host, so they follow the
rules of `save`: refused to a scope without `--save`, and in the audit log.
They change nothing in the cell.

**Only the cell's own files.** Its tree can hold a view of another cell's
files, a volume it shares, and `/run/rhizo`. Neither request goes into them:
`files` names them as what they are, and a path that leads through one is
refused. So nobody reads through a cell what their scope does not give.

**Memory.** The kernel takes the room of a part before it reads. When memory is
short a part is smaller, and with no room for one row or one byte the request
is refused and the kernel goes on.

**A cell that changes its files meanwhile.** Names come in their order, each
part from the name after the last one given. So over one listing no name comes
twice, and one that was there from the first part to the last is not left out;
one made, removed or renamed meanwhile may be there or not. `read-file` gives
the bytes of its moment, so a file written between two parts can come mixed.
The page reads between turns, when the agent writes nothing.

**What changed since the fork** needs what was there, and files carry no time
of change. So the session reads those of the origin at the fork, once for all
the copies, and for a new conversation when the agent is ready:

1. It forks. The copies are there at once and can answer.
2. It reads the origin's files, which are what the copies began with, as the
   origin's next message waits until they are read. Nothing else waits.

What was there belongs to the task: the copies Stop goes back to (D2) read
nothing, and after a Stop the task is compared with what it was before.

A cell made from a sheet, or that was there before the page, is not compared:
nothing says when it began. The files kept for all tasks take 64 MiB at most;
past that a task is not compared, and says so.

At most 1,000 files, 16 MiB and 10 seconds: past that, or for a branch the page did not
make, it lists the files and says that it cannot compare. A usual conversation
has a few small files, one request each and one for each directory. The most is
1,000 requests for as many files. How long the origin waited, over the emulated
serial line of a QEMU without KVM, which is the slowest link there is: 2 to 11 ms
for a usual conversation, 1.3 s for 900 files, 2.1 s for 1.3 MB. The 16 MiB would
take some 25 s there, so time has a bound of its own: a size says nothing of how
fast the link is. Over vsock with KVM, 900 files read twice, when the task
begins and to compare them, take 306 ms on Firecracker and 527 ms on Cloud
Hypervisor; over that serial line, 2.8 s. Changed text files show their lines side
by side; others, that they changed. A note on a line stays in the page until
all are sent, as one message with each file's path, line and text.

A suspended task shows its files once resumed. Against a kernel of the
version before, the page works without the changes.

**A limit to know.** By default Python snippets run in a **module child**, a
cell with files of its own, which a fork does not copy. What a snippet writes
there is not among the task's files; what the agent writes with `write_file`
is. The page says so where the files are.

**Considered: no new request**, by `save`: fork the branch, suspend the copy,
save it and end it. It works today, and each look sends the cell's whole memory
(17 MiB in the demo) and needs the room of another cell.

**Considered: the kernel says what changed**, from the blocks a copy still
shares. The origin goes on writing, or ends, and then nothing says what the
file was.

## D9. Windows with WSL 2

The browser on Windows opens `http://127.0.0.1:7446` in both of WSL's network
modes, by Microsoft's documentation. Other machines reach WSL only in
**mirrored** mode (Windows 11 22H2 on), with a firewall rule for the port; the
guide has both steps. In the older mode Windows would forward the port: every
visitor would have Windows' address, which defeats D5's check, and the page's
address would not be WSL's. So on Windows 10, which has no other, the page is
for that computer only, and the guide says so. The owner has
opened the page from Windows 11 with WSL 2, by its first link, and had answers
from Ollama. **Not verified:** the local network, which the guide says until
somebody has tried.

## D10. What the page is made of

The page will grow for a long time, so what counts is how fast and how safely
it changes. The owner chose this after comparing.

| Part | What | Why |
|---|---|---|
| Language | TypeScript | a message changed on one side shows before the page opens |
| Parts of the page | React 19 (MIT) | the largest choice of ready parts |
| Menus, dialogs | Base UI (MIT) | keyboard, focus and screen readers solved, no look of its own |
| Looks | Tailwind 4 (MIT) | the ten colours are its only ones: its own palette is removed |
| Tools | Bun 1.5 (MIT) | one program installs, builds, checks types, lints, formats and runs the small tests |
| Whole page | Playwright (Apache-2.0) | the same test again, in a real browser |

Measured on one small page, a change saved until the browser shows it: Bun
with React 10 ms, with Tailwind and Base UI added 30 ms, Vite with Preact 20
ms, and in all three what was typed stays. Bun with Preact (135 ms) and with
Solid 2 (140 ms) load the page again and lose it. The price is size: about 117
kB of compressed script against 6 kB with Preact, sent over one computer or
one local network.

**Considered: files written by hand, with no build.** That was this design's
first version. The mock-up already needed code of its own to keep a draft while
an answer came in. **Next.js** and **Astro** bring a server or a way of working
that this page has no use for: its server is `rhizo`.

- **Whoever uses or builds `rhizo` needs none of it.** The built files are
  committed in `cli/page/dist/` and taken into the executable. CI builds them
  again and fails if a byte differs; two builds in a row gave the same bytes.
- **Exact versions**, Bun's too, and a lock file with digests. No package's
  install script runs. The notices of all that is in the built files are one
  of them, linked from the page (rule 1 of `AGENTS.md`).
- **A pretend server**, `cli/page/dev/`, plays recorded conversations: slow
  answers, errors, twenty tasks. The page is worked on with it, with no VM, no
  model and no Rust build. It is in no executable. A host test makes the same
  events with the real server's code and compares them with the recordings, so
  the two cannot part.
- An agent working on the page may use any browser tool it likes; none is part
  of the repository.

## Risks

- **A hole in the server's own code.** No `unsafe` in it, few paths, everything
  bounded, and tests with hostile requests. It is not confined in a process of
  its own, as the package proxy's reader is: what it holds is the socket, which
  it needs. The review reads this part whole.
- **The certificate's warning teaches people to go on.** Hence the fingerprint
  in the terminal, and no plain HTTP on the network to fall back to.

- **More code of others in the page**, in the browser of whoever holds the
  cells. Exact versions, the lock file, no install scripts, built files that CI
  reproduces, and a policy that lets the page talk to nobody but its server.

## Decided by the owner

The tasks, both modes and all of the mock-up, by steps; the stack of D10; the
page first, with the agent there is; the password made at each start; the
conversation gone when `rhizo web` ends, until the change that keeps it.
