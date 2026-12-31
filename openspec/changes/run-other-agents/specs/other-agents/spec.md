# other-agents

## ADDED Requirements

### Requirement: The maker's own program
A task SHALL be able to run Claude Code or GitHub Copilot CLI as installed by the
person, unmodified, in a cell of its own. Rhizo SHALL NOT contain, download by
itself or modify either.

#### Scenario: Not installed
- **WHEN** no volume holds the program and a person asks for a task with it
- **THEN** no task starts, nothing is downloaded, and the page points to the guide that says how to install it

### Requirement: Nothing of the sign-in in Rhizo
A person SHALL sign in to the program itself, from a terminal. The page, its
server and the gate SHALL NOT ask for, show, read, keep, fill in or send any
part of a sign-in, nor take one from another program's files. No log, audit
record, argument or environment variable SHALL hold any part of it.

#### Scenario: Signed out
- **WHEN** a message is sent to a task whose program is not signed in
- **THEN** the page says so and gives the command to type in a terminal, with no field for a code or a token

#### Scenario: Looking for the token
- **WHEN** a pretend program signs in and keeps a known token
- **THEN** the token is in that program's volume and in no answer of the page, log, audit record, argument or environment variable

### Requirement: One sign-in for the tasks of a program
A program's sign-in SHALL be on one volume, which every task of that program
holds and no other cell does. A task's conversation and settings SHALL be its
own, and no other task SHALL read them. A template and a saved file SHALL NOT
hold the volume's contents. A save while a message is being answered SHALL be
refused.

#### Scenario: Signed in once
- **WHEN** a person signs in to a program once and then begins two tasks of it
- **THEN** both answer without signing in, and neither reads the other's conversation or settings

#### Scenario: Copy
- **WHEN** a signed-in task is copied
- **THEN** the copy has the task's files and conversation, and answers without signing in again

#### Scenario: Asleep and awake
- **WHEN** a signed-in task sleeps, the VM restarts and the task is woken
- **THEN** its next message is answered without signing in again

#### Scenario: Saved during an answer
- **WHEN** a save is asked for while the program is answering
- **THEN** it is refused and no file is written

### Requirement: Only the names it needs
The cell SHALL reach only the names of its task's list, on port 443, through a
door on the host that does not read what passes. A name that resolves to an
address that is not public SHALL be refused. A name beyond those the program
needs SHALL be added only by a person who administers.

#### Scenario: Another name
- **WHEN** the cell asks the door for a name outside its list, for another port, or with another task's secret
- **THEN** no connection is opened and the refusals are recorded in the audit log

#### Scenario: A name of the local network
- **WHEN** a name of the list resolves to `127.0.0.1` or to an address of the local network
- **THEN** no connection is opened

#### Scenario: Around the door
- **WHEN** the cell connects to a public address without the door
- **THEN** the connection fails

### Requirement: One person's plan
Only a person who administers SHALL begin such a task or write to it.

#### Scenario: From the local network
- **WHEN** a session from the local network sends a message to it
- **THEN** it gets 403 and the program does not start

### Requirement: Said before the first message
Before the first message of such a task the page SHALL say that the conversation
and the files the agent reads leave the computer and use up the person's plan,
and that no limit of spending is set. Nothing SHALL be sent until it is accepted,
which is recorded in the audit log.

#### Scenario: Not accepted
- **WHEN** a message is sent to the task without that acceptance
- **THEN** the server refuses it and the program does not start

### Requirement: Its answers are a cell's words
What the program writes SHALL reach the page as the bounded lines of any agent,
and be shown as text or the page's own Markdown.

#### Scenario: A program that writes something else
- **WHEN** the program writes markup, a line without end or lines of an unknown kind
- **THEN** the page shows no element of it, the message ends with an error that says so, and the next message works
