## ADDED Requirements

### Requirement: A page for conversations
`rhizo web` SHALL take the arguments of `rhizo chat` and serve a page on which
one talks to the same agents. It SHALL show each message, each line the agent
prints as it comes, each tool call with its arguments and result apart from
the answer, and the times of each turn. A message sent during a turn SHALL
wait for its end and be shown as waiting. The end of `rhizo web` SHALL leave
the cells as they are.

#### Scenario: A message with a tool call
- **WHEN** a message is sent from the page and the fake model answers with a tool call and then text
- **THEN** the page shows the call, its result, the text and the turn's times

#### Scenario: The same conversation logic
- **WHEN** the recorded conversation is held with `rhizo chat` after this change
- **THEN** its output is the recorded one

### Requirement: Branches as a tree
The page SHALL show the branches as a tree by which was forked from which, with
their states, and offer to fork, switch, suspend, resume and end them. A fork
SHALL show the conversation of its origin up to the fork. A command for a cell
that is no branch of the page SHALL be refused.

#### Scenario: Two forks
- **WHEN** a conversation is forked into two, and a message is sent to the first copy
- **THEN** the tree shows both under their origin, and only the first copy has the message

#### Scenario: Another cell
- **WHEN** a session asks to end a cell that `rhizo run` started
- **THEN** it is refused and the cell runs on

#### Scenario: Ended from a terminal
- **WHEN** `rhizo kill` ends a branch
- **THEN** the page shows it as ended

### Requirement: The files of a branch
The page SHALL list the files of a running branch, show their text, and tell
which were added, changed or removed since the branch was forked, or since the
agent was ready for one that was not. Where it cannot compare, it SHALL say so.
Finding out what a branch held at its fork SHALL NOT delay its copies.

#### Scenario: A file changed in a copy
- **WHEN** the agent writes a file, the branch is forked and the copy's agent writes the file again
- **THEN** the copy shows it as changed, with both texts, and the origin does not

#### Scenario: A copy answers at once
- **WHEN** a branch with many files is forked and a message is sent to the copy and one to the origin
- **THEN** the copy answers without waiting for the origin's files to be read, and the origin's message, held until then, is not part of what the copy is compared with

#### Scenario: Too much to compare
- **WHEN** a branch held more than 16 MiB of files at its fork
- **THEN** the page lists its files and says that it cannot tell what changed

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
`Host` is not the address served, and a `POST` if its `Origin` is not the
page's. No `GET` SHALL change anything.

#### Scenario: A page open in the same browser
- **WHEN** a page of another site, or of another port of 127.0.0.1, sends a command to the server from a browser that has a session
- **THEN** it is refused, and that page reads nothing of the answer

#### Scenario: A name that points here
- **WHEN** a request comes with the `Host` of a name that resolves to 127.0.0.1
- **THEN** it is refused

#### Scenario: A stolen cookie
- **WHEN** another server on 127.0.0.1 sends the cookie it was given, without the token
- **THEN** it is refused

### Requirement: The local network only when asked
With `--lan ADDRESS`, `rhizo web` SHALL listen on that address only, which
SHALL be one of the host's in 10.0.0.0/8, 172.16.0.0/12 or 192.168.0.0/16, with
TLS and a password always. It SHALL close, before reading from it, a connection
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

### Requirement: Limited tries
After 5 wrong passwords in a minute from an address, or 30 in all, `rhizo web`
SHALL refuse further tries until the minute has passed, right ones included,
without effect on the sessions there are.

#### Scenario: Guessing
- **WHEN** an address sends 5 wrong passwords and then the right one within a minute
- **THEN** the sixth is refused, and somebody already inside goes on

### Requirement: Sessions shared and ended
All sessions SHALL see the same branches and messages, each message with the
name its sender gave, and have the same rights. The page SHALL list the
sessions, and any SHALL be ended from it: its next request is refused and its
stream closed. A session SHALL end after 12 hours without a page open, and all
with `rhizo web`.

#### Scenario: Two people
- **WHEN** two people are inside and one sends a message
- **THEN** both see it with the sender's name, and both see the answer

#### Scenario: A session ended
- **WHEN** one session ends another
- **THEN** the other gets nothing more, and enters again only with the password

### Requirement: What a cell says is text
What a cell, a model or a person writes, file names and contents included,
SHALL be shown as text: it SHALL add no element to the page, run nothing and
cause no request. Control characters and those that reorder text SHALL be
written out. The page SHALL load nothing from elsewhere, be shown inside no
other page, and have a content policy that refuses inline script and markup
made from strings.

#### Scenario: A hostile cell
- **WHEN** a cell prints tags, scripts, event handlers and links, and names its files so, with the page open in a real browser
- **THEN** the page shows those characters, has no element more than for plain text, and no request goes anywhere but to the server

### Requirement: Bounded server
`rhizo web` SHALL bound the size and the time of a request, the connections,
those without a session counted apart, the sessions, the messages waiting and
the conversation it keeps, and SHALL say on the page when it dropped part of
one. No bytes sent to it SHALL end it.

#### Scenario: Connections that say nothing
- **WHEN** more connections than allowed are opened without a session and send nothing
- **THEN** those inside go on, and each silent one is closed within 10 seconds
