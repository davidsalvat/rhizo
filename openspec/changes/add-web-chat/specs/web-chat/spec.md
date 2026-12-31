## ADDED Requirements

### Requirement: A page for conversations
`rhizo web` SHALL take the arguments of `rhizo chat` and serve a page on which
one talks to the same agents. It SHALL show each message, each line the agent
prints as it comes, each tool call with its arguments and result apart from
the answer, and the times of each turn. A message sent during a turn SHALL
wait for its end and be shown as waiting. It SHALL say when the agent it
started has no tools. The end of `rhizo web` SHALL leave
the cells as they are.

#### Scenario: A message with a tool call
- **WHEN** a message is sent from the page and the fake model answers with a tool call and then text
- **THEN** the page shows the call, its result, the text and the turn's times

#### Scenario: An agent without tools
- **WHEN** a task is started with `--tools none`, or on a kernel without Python
- **THEN** the task says that its agent has no tools

#### Scenario: The same conversation logic
- **WHEN** the recorded conversation is held with `rhizo chat` after this change
- **THEN** its output is the recorded one

### Requirement: Tasks
The page SHALL show conversations as a list of tasks, each named by its first
message, with whether it works, has an answer not seen, or is ended. It SHALL
offer to start one, and to delete one after asking. It SHALL NOT need its user
to fork, suspend or resume. A command for a cell that is no task of the page
SHALL be refused.

#### Scenario: Another cell
- **WHEN** a session asks to delete a cell that `rhizo run` started
- **THEN** it is refused and the cell runs on

#### Scenario: From a terminal
- **WHEN** `rhizo kill` ends the cell of one task, and `rhizo suspend` suspends that of another, which then gets a message
- **THEN** the page shows the first as ended, and the second answers

### Requirement: A task waits for room
When no agent starts for a task, the page SHALL say so and why, SHALL NOT call
it ended, and SHALL keep its messages, in order, for the agent that starts once
its user tries again. When the VM lacks the memory, the page and `rhizo chat`
SHALL say how much one agent takes, how much is free, and both ways out: to end
one, or a larger VM, with its command and that it ends the conversations there
are.

#### Scenario: A full VM
- **WHEN** a task is started in a VM with no room for one more agent, another is deleted, and its user tries again
- **THEN** the page says that the VM is full, and then the message sent at first is answered in the same task

### Requirement: A deleted task is gone
Deleting a task, after a question, SHALL end its agent and forget what was said
in it, in every page. Its memory and its place among the tasks SHALL be free for
another, and its number SHALL be given to none.

#### Scenario: As many again
- **WHEN** as many tasks as there may be are started and deleted
- **THEN** as many more can be started

### Requirement: Several ideas at once
The page SHALL offer to try 2 to 6 ideas at once in copies of a task, to go on
with one of them, and to bring back one set aside. A copy SHALL show the
conversation of its origin up to the copy.

#### Scenario: Two ideas
- **WHEN** two ideas are given to a task
- **THEN** two copies work at once, each with the conversation up to there and only its own idea

#### Scenario: One is kept
- **WHEN** the user goes on with the second idea, and later brings back the first
- **THEN** the task went on with what the second had, and the first is a task again as it was left

#### Scenario: No more room
- **WHEN** 16 ideas are set aside and one more is
- **THEN** the one set aside first is ended, and no task shown is

#### Scenario: An idea makes room
- **WHEN** a task is started in a VM whose memory is that of ideas set aside
- **THEN** the one set aside first is ended, and the task starts

#### Scenario: Too many for the memory
- **WHEN** more ideas are tried than the VM has memory for
- **THEN** none is, the page says so, what was written stays, and nothing set aside is ended for them

#### Scenario: One model for all copies
- **WHEN** the model of a task with copies is to be changed
- **THEN** the page names the copies, whose model changes too, and refuses while one answers

### Requirement: Stop
The page SHALL offer to stop a turn. The task SHALL then go on with the files
and the conversation it had before the turn's message, which SHALL come back
to its box. The page SHALL say that what the turn did outside its cell stays
done. When going back is not possible, the message SHALL be sent all the same
and the page SHALL say so.

#### Scenario: A model that never answers
- **WHEN** a message is sent, the model does not answer, and the user stops it and sends another
- **THEN** the task answers the second and knows nothing of the first

#### Scenario: Nothing left behind
- **WHEN** a turn ends by itself
- **THEN** no cell that the page made for going back is left

#### Scenario: Tools in a cell of their own
- **WHEN** a turn of an agent with its tools in Bun is stopped, or ideas are tried from it
- **THEN** its snippets find the variables and files they had before that message, and no cell of a copy that went is listed

#### Scenario: Bun is asked for
- **WHEN** `rhizo web --tools bun` is started and Bun has not run there yet
- **THEN** it asks at the terminal, saying what it fetches, how much and the memory it takes, and serves nothing before the answer; with no terminal it refuses and names `--yes`

#### Scenario: No room to go back
- **WHEN** a message is sent in a VM with no memory for a copy of the task's cell
- **THEN** it is answered, and until then the page says that the answer cannot be stopped and why

#### Scenario: A new task needs the room
- **WHEN** a task is started while the memory it needs is that of a copy
- **THEN** it starts, and the page says that the answer which had the copy cannot be stopped any more

### Requirement: What the user does shows at once
A message SHALL be shown before the server has it, and marked with a way to
send it again if it does not arrive. A draft SHALL stay with its task while
the page is open; what is written or sent while a new task begins SHALL be
that task's. The page SHALL show the agent's step only as the agent
printed it. It SHALL have a comfortable and a compact mode, with the same
functions, and be usable by keyboard alone; single-key shortcuts SHALL do
nothing while one types.

#### Scenario: A message that does not arrive
- **WHEN** the server cannot be reached and a message is sent
- **THEN** it is shown as not sent, and sending it again works once the server is back

#### Scenario: A draft
- **WHEN** a message is half written in one task and an answer comes in another, which is opened and left
- **THEN** the half message is still there

#### Scenario: Typing on while a task begins
- **WHEN** a first message is sent, and a second is sent and a third half written before its task has begun
- **THEN** both sent show at once, one task has them in that order, and the third is in its box, where typing goes on

#### Scenario: Another task while one begins
- **WHEN** a first message is sent, and another task is opened before its task has begun
- **THEN** the page stays at the one opened, and the new one gets its messages and its draft

### Requirement: Formulas are drawn
A formula of a model between `\[` and `\]`, `$$`, `\(` and `\)`, or `$` where it
can be no money, SHALL be drawn once it has ended, with MathML for who listens
to the page. One that cannot be read, or asks for what the page does not take,
SHALL be shown as it was written, whole. Nothing of a formula SHALL load, lead
elsewhere, define commands or be drawn outside its place.

#### Scenario: Money
- **WHEN** a model says "$5 and $10"
- **THEN** the page shows that text

#### Scenario: A formula that comes in pieces
- **WHEN** half of a formula has come, and then the rest
- **THEN** it is shown as written until its end, and drawn from then on

#### Scenario: A hostile formula
- **WHEN** a formula has a link, an image, a class, a definition or a length of 900 em
- **THEN** it is shown as it was written or within its bounds, and nothing is asked of another server

### Requirement: One line for what an agent did
Thoughts and steps with no answer between them SHALL be one folded line. While
the agent works it SHALL say what it does now, and afterwards how long that
took, how many steps it had and how many failed. Opened, it SHALL show each in
its order, a step's result apart from what it was given. What the agent says of
an answer that is not whole SHALL be shown apart from the answer.

#### Scenario: Eight rounds
- **WHEN** an agent thinks and uses a tool eight times, one of which fails, and then answers
- **THEN** the page shows one line with the time, 8 steps and 1 failed, and the answer; opened, it has the eight thoughts and steps in order, and tells which failed

#### Scenario: An answer that is cut
- **WHEN** an answer reaches the model's limit
- **THEN** a notice after what came of it says so

#### Scenario: The model's server fails
- **WHEN** the model's server answers a message with an error
- **THEN** a notice says in words what the server said, has the raw answer folded, and offers to send the message again

### Requirement: A page for any screen
All of the page SHALL fit a width of 320 pixels, and all its text SHALL have
a contrast of at least 4.5, in light and in dark.

#### Scenario: A phone
- **WHEN** the page is 320 pixels wide and an answer comes in a task that is not shown
- **THEN** it says so without the list being open, and the list opens over the conversation

#### Scenario: Keyboard alone
- **WHEN** somebody with no pointer opens a task, unfolds a step and sends a message
- **THEN** each is reached by Tab, arrows and Enter, and what has the focus can be seen

### Requirement: A page of its server
A page that is open while another `rhizo web` begins to answer it, with another page
inside, SHALL load itself again.

#### Scenario: A tab left open
- **WHEN** a tab of an older `rhizo web` is open, and the user enters a newer one in another tab
- **THEN** the older tab shows the newer page as soon as it is connected again

### Requirement: Built files that anybody can check
The page's built files SHALL be in the repository, and CI SHALL build them
again and fail when they differ. Building and using `rhizo` SHALL need none of
the page's tools. The page SHALL give the licence notices of the code of
others in it.

#### Scenario: A built file changed by hand
- **WHEN** a pull request changes a built file and not its source
- **THEN** CI fails

### Requirement: The files of a task
The page SHALL list the files of a running task, show their text, and tell
which were added, changed or removed since its cell was forked, or since the
agent was ready for one that was not. Where it cannot compare, it SHALL say so.
Finding out what a branch held at its fork SHALL NOT delay its copies. Notes
written on lines of a change SHALL be sent together, as one message.

#### Scenario: A file changed in a copy
- **WHEN** the agent writes a file, the branch is forked and the copy's agent writes the file again
- **THEN** the copy shows it as changed, with both texts, and the origin does not

#### Scenario: A copy answers at once
- **WHEN** a branch with many files is forked and a message is sent to the copy and one to the origin
- **THEN** the copy answers without waiting for the origin's files to be read, and the origin's message, held until then, is not part of what the copy is compared with

#### Scenario: Too much to compare
- **WHEN** a branch held more than 16 MiB of files at its fork, or reading them takes more than 10 seconds
- **THEN** the page lists its files and says that it cannot tell what changed, and the origin's message waits no longer

#### Scenario: Notes on two files
- **WHEN** notes are written on lines of two files and sent
- **THEN** the agent gets one message with the path, the number, the line and the note of each

### Requirement: This computer only by default
Without `--lan`, `rhizo web` SHALL listen on 127.0.0.1 only and print a link
whose secret works once and is part of no request's address. It SHALL refuse a
port that cells can reach by an opening of the deny floor, with `--lan` too.

#### Scenario: A link used twice
- **WHEN** the link is opened, and then opened in another browser
- **THEN** the first is let in and the second is not

#### Scenario: Another machine
- **WHEN** another machine of the network connects to the port
- **THEN** nothing listens there

### Requirement: Every request proves its session
Every request but those for the page's own files and for entering SHALL need
both a cookie, `HttpOnly` and `SameSite=Strict`, and a token that only the
page's own origin, port included, can read. A request SHALL be refused if its
`Host` is neither the address served nor, without `--lan`, `localhost` with its
port, and a `POST` if its `Origin` is not that of its `Host`. A session SHALL be
taken only by the one of the two names it began with. No `GET` SHALL change
anything.

#### Scenario: A page open in the same browser
- **WHEN** a page of another site, or of another port of 127.0.0.1, sends a command to the server from a browser that has a session
- **THEN** it is refused, and that page reads nothing of the answer

#### Scenario: A name that points here
- **WHEN** a request comes with the `Host` of a name, other than `localhost`, that resolves to 127.0.0.1
- **THEN** it is refused

#### Scenario: From Windows
- **WHEN** `rhizo web` runs in WSL2
- **THEN** its link has `localhost`, and a session begun by it is refused by 127.0.0.1

#### Scenario: A stolen cookie
- **WHEN** another server on 127.0.0.1 sends the cookie it was given, without the token
- **THEN** it is refused

### Requirement: The local network only when asked
With `--lan ADDRESS`, `rhizo web` SHALL listen on 127.0.0.1 and on that address
only, which SHALL be one of the host's in 10.0.0.0/8, 172.16.0.0/12 or
192.168.0.0/16, there with TLS and a password always. It SHALL close, before reading from it, a connection
from an address outside those ranges. It SHALL print the SHA-256 of its
certificate, which stays the same from one start to the next while it is valid
and the address is the same.

#### Scenario: Addresses refused
- **WHEN** `--lan` is given `0.0.0.0`, a public address or one the host does not have
- **THEN** `rhizo web` does not start, and says which addresses it could take

#### Scenario: A router that forwards the port
- **WHEN** a connection comes from a public address
- **THEN** it is closed with nothing sent

#### Scenario: Without TLS
- **WHEN** a browser asks for the page over plain HTTP
- **THEN** it gets no page, and no password is asked for

### Requirement: Two ways in, apart
A session SHALL be here if it entered at 127.0.0.1 and a guest's if it entered
at the address of `--lan`, whatever its requests say and wherever they come
from. Each address SHALL answer only to its own name, and the link, the
password, the cookie and the token of one SHALL open nothing on the other.

#### Scenario: From this computer, by the network's address
- **WHEN** somebody on this computer opens the network's address and gives the password
- **THEN** the session is a guest's

#### Scenario: Keys of the other side
- **WHEN** a request comes to one address with the cookie and the token, or the name, of the other
- **THEN** it is refused, and the link given on the network's side counts as a wrong password

### Requirement: Limited tries
After 5 wrong passwords in a minute from an address, or 30 in all, `rhizo web`
SHALL refuse further tries until the minute has passed, right ones included,
without effect on the sessions there are.

#### Scenario: Guessing
- **WHEN** an address sends 5 wrong passwords and then the right one within a minute
- **THEN** the sixth is refused, and somebody already inside goes on

### Requirement: Sessions shared and ended
All sessions SHALL see the same tasks and messages, each message with the
name its sender gave. A guest SHALL NOT make, grant, keep or answer anything,
nor choose a model. The page SHALL list the sessions; one that is here SHALL
end any, and a guest only guests'. The next request of one that ended is
refused and its stream closed. A session SHALL end after 12 hours without a
page open, and all with `rhizo web`.

#### Scenario: Two people
- **WHEN** two people are inside and one sends a message
- **THEN** both see it with the sender's name, and both see the answer

#### Scenario: From the network
- **WHEN** a guest sends any command that makes, grants, keeps or answers
- **THEN** it is refused, before what it asks is read, and nothing is done

#### Scenario: A session ended
- **WHEN** one session ends another
- **THEN** the other gets nothing more, and enters again only with the password

#### Scenario: A guest ends the owner's
- **WHEN** a guest asks to end a session that is here
- **THEN** it is refused, and that session goes on

### Requirement: The marks of an answer are shown
The marks of a model's answer SHALL be shown as headings, bold, italics, code,
lists, quotes and tables, by elements of the page's own that take nothing but
text from it. A link SHALL be shown as its text and its whole address, and lead
nowhere. What a tool printed or a person wrote SHALL be shown as it is. Reading
an answer SHALL take time in proportion to its length, whatever it holds.

#### Scenario: Hostile marks
- **WHEN** a model's answer has links and images to elsewhere, tags within marks, and an address with characters that reorder or hide text
- **THEN** the page has the elements that harmless text with the same marks has, none leads or loads anything, and each address is seen whole with those characters written out

### Requirement: The conversation can be read
What one reads SHALL have the same size in both modes, and its lines a bounded
length however wide the screen. A message that is sent SHALL come into view,
wherever one was reading; an answer that arrives SHALL NOT move what one reads.

#### Scenario: Reading above
- **WHEN** one reads an earlier answer while another arrives, and then sends a message
- **THEN** nothing moves until the message is sent, and then it is in view

### Requirement: What a cell says is text
What a cell, a model or a person writes, file names and contents included,
SHALL be shown as text: no tag in it SHALL become an element, and it SHALL
run nothing and cause no request. Control characters and those that reorder
text SHALL be written out.

#### Scenario: A hostile cell
- **WHEN** a cell prints tags, scripts, event handlers and links, and names its files so, with the page open in a real browser
- **THEN** the page shows those characters, has no element more than for plain text, and no request goes anywhere but to the server

### Requirement: The page is closed to others
The page SHALL load nothing from elsewhere, be shown inside no other page, and
have a content policy that refuses inline script and markup made from strings.

#### Scenario: Framed
- **WHEN** a page of another site puts this one in a frame
- **THEN** the browser shows nothing of it there

### Requirement: The page holds the end of a long task
The page SHALL hold the last 256 KiB of a task at most, and say so when there
was more.

#### Scenario: A cell that prints without end
- **WHEN** a cell prints as fast as it can and a message is written to it
- **THEN** the page takes and sends the message, and says that what was said first is not kept

### Requirement: Bounded server
`rhizo web` SHALL bound the size and the time of a request, the connections,
those without a session counted apart, the sessions, the messages waiting and
the conversation it keeps, and SHALL say on the page when it dropped part of
one. No bytes sent to it SHALL end it.

#### Scenario: Connections that say nothing
- **WHEN** more connections than allowed are opened without a session and send nothing
- **THEN** those inside go on, and each silent one is closed within 10 seconds
