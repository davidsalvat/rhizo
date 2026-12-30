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

`cli/src/chat/session.rs` holds the branches, which was forked from which,
their states, the turn each is on, the messages waiting for it, and what was
said. It gets commands and the kernel's messages, and gives events: a line, a
turn's end with its times, a branch made, a state changed. It prints nothing
and reads no keyboard. `rhizo chat` prints the events; `rhizo web` sends them
to the browsers.

As in the terminal, a message sent during a turn waits for its end and says
so (at most 16 wait on a branch). A fork, a suspend and a look at the files
wait too. Ending does not: it is the way out of a model that does not answer.

The web side has a thread and a connection to the server per branch, as
`rhizo attach` has, and a connection per command, as a command typed has. So a
slow suspend holds nobody else.

**Considered: the web server running `rhizo chat`** and reading its output. It
would parse text made for people, and one process talks to one branch.

**What is a tool call?** The agent's own lines (`  [tool] NAME`), read once,
in the session. A model can write such a line in its answer. The page shows
what the cell printed, not a proof of what it did, and a marker of another
form would change nothing: the cell writes that too.

## D2. What the page does

Three columns, one at a time on a narrow screen: the tree, the conversation,
the files. The tree shows each branch's cell number, state and first message.
A fork starts with the conversation of its origin up to there. Ending asks
once more. "New conversation" is there if `rhizo web` got `--llm` and
`--model`; nobody can name another endpoint from the page.

The server gives the page seven commands and no more: say, fork, suspend,
resume, end, new, and end a session. Each names a branch of this session, and
any other cell is refused. That bounds the page, not somebody who breaks the
server's code.

**Considered: a scope.** `rhizo scope` limits a client to one cell's subtree.
A conversation is a root and its forks are its siblings, so there is no such
subtree. A cell made to hold them all would change what `rhizo chat` makes.

What was said is kept in memory: at most 1 MiB a branch and 64 MiB in all, the
oldest dropped first, and the page says so. It goes when `rhizo web` ends. The
cells go on and the agent remembers, and `rhizo web N` talks to it again with
an empty page. A file would hold everything people typed; the owner may ask for
it (open question 2).

## D3. HTTP

HTTP/1.1, one request per connection, a thread for each, written here as the
package proxy's is. The page is three files inside the executable. `GET
/events` sends the whole state and then each change, one JSON object a line;
`GET /files` reads; `POST /enter` and `POST /do` are all that changes
anything. A browser that reads too slowly is cut off and gets the whole state
when it connects again.

Bounds: a head of 16 KiB, a body of 128 KiB (a message of 64 KiB, escaped), 10
seconds for the TLS handshake and the request, 32 connections that have not
shown a session, and 64 that have. The two are counted apart, so strangers
cannot take the places of those inside.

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
three files needs both:

- a cookie, `HttpOnly` and `SameSite=Strict`, which no script reads;
- a token the script keeps in the page's storage and sends in a header.

The cookie alone is not enough. **Cookies and `SameSite` do not look at the
port** (RFC 6265, 8.5): any other server on 127.0.0.1, a cell's page published
there among them, is sent this cookie, and its requests count as the same
site. The page's storage belongs to the address with its port, and another
origin cannot send the header without a permission that is never given.

Also checked, before anything else is read: `Host` is exactly the address and
port served (which stops a name of somebody else's that points here), and
`Origin` on each `POST` is exactly the page's. No `GET` changes anything.

As `--publish` does, `rhizo web` refuses a port that an opening of the floor
lets cells reach, on 127.0.0.1 and with `--lan` alike.

## D5. Getting in, from the local network

`--lan ADDRESS` serves on that address **instead**: one listener, one way in.

- **The address** must be the host's and private: 10/8, 172.16/12, 192.168/16.
  Never "all". Without one, or with another, the message lists those it can be.
- **Who connects** must have a private address too, or the connection is
  closed before a byte is read. A router that forwards the port shows the
  internet's addresses, and gets nothing. A tunnel or a proxy on another
  machine of the network does not show them: the guide says not to make one.
- **TLS always**, 1.2 or 1.3, by `rustls`, already here. The certificate is
  `rhizo web`'s own, for that address, valid a year. It and its key are in the
  state directory, mode 0600, and used again, so a browser is told once.
- **Checking it.** No authority signs it, so the browser warns. The terminal
  prints the certificate's SHA-256; the browser shows it from the warning. Who
  goes on without comparing may be giving the password to somebody in between.
- **The password** is made by `rhizo web` at each start, 80 random bits as four
  groups of four, and printed. It is never in a link. It is compared through
  its digest.
- **Tries**: 5 a minute from an address and 30 in all, then refused unread. A
  neighbour can use up the 30; those inside notice nothing.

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
often used elsewhere, and kept on the disk (scrypt, already here). Open
question 1.

## D6. Several people

All who enter share the branches and see each other's messages, with the name
each typed on entering. All may do everything the page does. The page lists the
sessions (name, address, since when) and any can be ended. A session ends by
itself after 12 hours without a page open, and all end with `rhizo web`. The
terminal prints each entry, refusal and end.

What this **does not** protect from, said in the guide and `docs/security.md`:

- Whoever enters can read every conversation and its files, end any branch and
  use up the model's quota.
- A name is what somebody typed. The audit log says the host did it, not who.
- Ending a session keeps nobody out who still has the password. Only a new
  start does, as it makes a new one.
- What people type goes to the model, and to every tool the model calls.
- Somebody on the network can make the page slow or unreachable.

## D7. What a cell says is text

- The server writes out control characters and those that reorder text, with
  the function the terminal uses (`cli/src/screen.rs`), and sends JSON.
- The script puts it in the page as text nodes only. No Markdown, no links made
  from it.
- `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src
  'self'; connect-src 'self'; base-uri 'none'; form-action 'none';
  frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types
  'none'`. With the last two the browser itself refuses `innerHTML`. Also
  `nosniff`, `no-referrer`, `no-store`, and same-origin for resources and
  opener.
- What `rhizo` says has its own place and look, where no cell's text goes.

**The test that tries to break it** runs a real browser without a window on the
page (the runner's Chrome, named by `RHIZO_BROWSER`), with a fake kernel whose
cell prints tags, scripts, event handlers, `javascript:` links, JSON and header
breaks, and gives its files such names. It reads the page the browser built:
the text is there, no element is new, and a listener beside it got no request.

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

At most 1,000 files and 16 MiB: past that, or for a branch the page did not
make, it lists the files and says that it cannot compare. A usual conversation
has a few small files, one request each and one for each directory. The most is
256 requests for the 16 MiB, or 1,000 for as many files. Task 5.2 measures how
long the origin waits, for a usual conversation and at both bounds, and lowers
the bounds if it is more than a second. Changed text files show their lines side
by side; others, that they changed.

A suspended branch shows its files once resumed. Against a kernel of the
version before, the page works without the column.

**A limit to know.** By default Python snippets run in a **module child**, a
cell with files of its own, which a fork does not copy. What a snippet writes
there is not among the branch's files; what the agent writes with `write_file`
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
for that computer only, and the guide says so. **Not verified:** it needs a
Windows machine, and the guide says so until somebody has tried.

## Risks

- **A hole in the server's own code.** No `unsafe` in it, few paths, everything
  bounded, and tests with hostile requests. It is not confined in a process of
  its own, as the package proxy's reader is: what it holds is the socket, which
  it needs. The review reads this part whole.
- **The certificate's warning teaches people to go on.** Hence the fingerprint
  in the terminal, and no plain HTTP on the network to fall back to.

## Open questions, for the owner

1. The password: made at each start (proposed), or one they choose and keep.
2. The conversation on the page: gone when `rhizo web` ends (proposed), or kept
   in a file only their user can read.
