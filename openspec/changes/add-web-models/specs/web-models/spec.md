## ADDED Requirements

### Requirement: An agent reaches only the model given to it
An agent that `rhizo chat`, `rhizo web` or `rhizo run python-agent` starts SHALL
reach only the model given to it. The host SHALL decide the model, the key and
the limit of each request, whatever the request says. A task and the copies made
of it SHALL have the same model and one limit between them. An agent SHALL keep
its model when the command that started it ends, and while the VM runs.

#### Scenario: Another model asked for
- **WHEN** a cell sends a request that names another model and has fields the agent does not use
- **THEN** the model server gets the model of the task and none of those fields

#### Scenario: Another path
- **WHEN** a cell asks for anything but its task's conversation, or uses a path that is no task's
- **THEN** it gets 404 and the model server gets nothing

#### Scenario: Another task's path
- **WHEN** the cell of one task asks for paths that another task's begins with, or that are nobody's
- **THEN** it gets the same answer to all, and nothing tells whether the other exists

#### Scenario: Left and found again
- **WHEN** `rhizo chat` is ended with Ctrl-C and `rhizo chat N` talks to its cell again
- **THEN** the agent answers with the same model

#### Scenario: A page in the browser
- **WHEN** a page of another origin sends a request to a task's path
- **THEN** it is refused and the model server gets nothing

#### Scenario: Stop
- **WHEN** a cell ends while a local model answers it
- **THEN** the connection to the model server is closed

### Requirement: Only this computer administers
Choosing, changing and unloading models, and keys, sign-ins and limits, SHALL be
only for sessions opened on this computer, checked at the server by how the
session began. A session of the local network SHALL NOT have them, after a
restart either. No cell SHALL reach them.

#### Scenario: From the network
- **WHEN** a session opened with the password of `--lan` sends any of those commands
- **THEN** it is refused before its content is read, and nothing changes

#### Scenario: A cell that prints a command
- **WHEN** a cell prints what the page would send, or the page's own words of a confirmation
- **THEN** it is shown as text, and nothing is done

### Requirement: What takes something away is confirmed twice
Unloading a model that a task uses and removing a key SHALL need a second
request, with a number the server gave for that action and session, that works
once and for one minute. The server SHALL say what is affected.

#### Scenario: Without the number
- **WHEN** a session sends the action alone, with a used number, or with that of another action
- **THEN** nothing is unloaded nor removed, and it gets what would be affected

#### Scenario: Something changed meanwhile
- **WHEN** another task starts to use the model between the two requests
- **THEN** the second does nothing and names the new task too

### Requirement: A record of each action
Each action of administration SHALL be in the host's audit log before it is
done, without any key or token. If it cannot be written, the action SHALL NOT be
done.

#### Scenario: A model changed
- **WHEN** the model of a task is changed
- **THEN** `rhizo audit tail` shows the task and both models, and `rhizo audit verify` finds the chain whole

#### Scenario: No room for the record
- **WHEN** the record cannot be written
- **THEN** the task keeps its model and the page says why

### Requirement: The models there are
The page SHALL list the models of the `--llm` server: with Ollama, their size,
those loaded, and how much of each is on the graphics card; with a server that
only tells names, the names and that the rest is not known. A model that does
not run on this computer SHALL be told apart. What the server answers SHALL be
bounded and shown as text.

#### Scenario: Ollama
- **WHEN** the server has three models, one loaded with half of it on the card, and one with a `remote_host`
- **THEN** the page shows the three, the half, and that the last is hosted

#### Scenario: A server that only tells names
- **WHEN** the server answers `/v1/models` and not `/api/tags`
- **THEN** the page shows the names and offers no unloading

#### Scenario: A short context
- **WHEN** a task with tools uses a model that Ollama loaded with 4,096 tokens of context
- **THEN** the page says that it is short for an agent, and how to set a longer one in Ollama

#### Scenario: A hostile answer
- **WHEN** the server answers without end, or with markup and control characters in a name
- **THEN** the page shows text within the bounds, and the tasks go on

### Requirement: Whether a model fits
The page SHALL say of each local model that it should fit, that it will not fit
beside those loaded, that it is larger than the card, or that it is not known;
and that it is an estimate. It SHALL say what happens when it does not fit. It
SHALL NOT forbid choosing it. Nothing from the page SHALL go into the program
that reads the card's memory.

#### Scenario: Two that do not fit together
- **WHEN** a model fits in the card's memory and not in what is free
- **THEN** the page names the one loaded and says that the two would take turns

#### Scenario: No card that is known
- **WHEN** `nvidia-smi` is missing, does not end, or answers no numbers, or the model server is another computer
- **THEN** the page says that it is not known, and the model can be chosen

### Requirement: Choosing a model
A new task SHALL use the model chosen for it, or that of the arguments. The model
of a conversation SHALL be changeable between questions, keeping the cell, its
files and what was said, after saying that the new one reads all of it again.
Two tasks SHALL be able to use two models at once.

#### Scenario: Two tasks at once
- **WHEN** two tasks with two models get a question each
- **THEN** each question reaches its own model, and neither waits for the other in `rhizo web`

#### Scenario: Changed within a conversation
- **WHEN** the model is changed and another question is sent
- **THEN** the new model gets the whole conversation, the cell is the same, and the page shows from where it answers

#### Scenario: While it answers
- **WHEN** the model of a task that is answering is changed
- **THEN** it is refused, and the answer goes on

### Requirement: Unloading a model
The page SHALL offer to unload a loaded model where the server has a documented
way, and warn when a task uses it.

#### Scenario: Not used
- **WHEN** a loaded model that no task uses is unloaded
- **THEN** the server is asked to, and the list shows it as not loaded

### Requirement: Keys stay on the host
Keys and tokens SHALL be kept in a file only the owner can read, and SHALL be in
no argument, environment, log, audit record, answer to the page, cell, VM or
snapshot. They SHALL be sent only to the address they were given for, over
verified HTTPS, following no redirect. None SHALL be taken from another
program's files.

#### Scenario: Looked for everywhere
- **WHEN** a task talks to a hosted model whose key is a known text, and is then suspended to a file
- **THEN** that text is in the file of keys, of mode 0600, and in the request to the provider, and not in the page's answers, the logs, the audit log, the arguments of the processes nor the snapshot

#### Scenario: A provider that quotes the key
- **WHEN** the provider refuses with an error that has the key in it
- **THEN** the page and the agent get its status and words of `rhizo web`

#### Scenario: A redirect
- **WHEN** the provider answers with a redirect to another address
- **THEN** that address gets nothing

### Requirement: A hosted model is accepted first
Before a conversation goes to a hosted model, the page SHALL say who receives
it, that it leaves the computer, that it may cost money, and the task's limit;
and the server SHALL refuse it until that is accepted. For a conversation already
begun, it SHALL say that what was said goes too. A hosted model SHALL NOT be the
one of a new task unless chosen for it.

#### Scenario: Not accepted
- **WHEN** a task is started with a hosted model, and the acceptance is not in the request
- **THEN** no cell starts and the provider gets nothing

### Requirement: A limit for each task
A task with a hosted model SHALL have a limit of tokens, with what is used shown.
A request that could pass it SHALL NOT be sent. What the provider does not count
SHALL be counted by an estimate. The page SHALL say that it is no limit in money.

#### Scenario: The limit reached
- **WHEN** what is left is less than a request may use
- **THEN** the provider gets nothing, the page says why, and a session that administers may raise it

#### Scenario: Copies at once
- **WHEN** six copies of a task ask at once with room for two requests
- **THEN** the provider gets two

#### Scenario: An answer that never comes
- **WHEN** the provider takes a request and closes the connection
- **THEN** what was set aside for it stays as used

### Requirement: A ChatGPT plan
The page SHALL offer to sign in with ChatGPT in the browser, by the flow OpenAI
documents for open-source applications, and use the plan for the tasks that
choose it. `rhizo web` SHALL NOT see the password. It SHALL say when the plan is
in use, link to where OpenAI shows its use, and delete the tokens at sign-out.

#### Scenario: An answer to a sign-in not asked for
- **WHEN** the return address gets a code with another `state`, or an identity token with a bad signature or another `nonce`
- **THEN** nothing is kept, and who was signed in stays so

#### Scenario: A plan used up
- **WHEN** OpenAI answers that the plan's limit is reached
- **THEN** the page says so with the link, and the task can go on with another model
