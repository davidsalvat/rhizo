# workloads

## ADDED Requirements

### Requirement: Static chat agent without tools
Started without tools, the static chat agent SHALL send requests with no
`tools` and a system prompt that says it has none. A tool the model calls
all the same SHALL be answered with an error.

#### Scenario: A model that calls a tool it was not told of
- **WHEN** the model answers an agent without tools with a tool call
- **THEN** nothing runs, the model reads that no such tool exists, and the conversation goes on

### Requirement: The last request of a message
The static chat agent SHALL send the model 8 requests at most for a message.
The last one SHALL offer no tools and tell the model to answer with what it
has. When the model's server cannot read a call that the model wrote, the
agent SHALL tell the model so and ask again, within those 8. A call SHALL be
shown before it runs.

#### Scenario: A call that its server cannot read
- **WHEN** the server answers "error parsing tool call", with a status or in the middle of an answer
- **THEN** the model is asked again with what was done so far, and the user reads its answer

#### Scenario: A model that goes on calling
- **WHEN** the model answers seven requests in a row with tool calls
- **THEN** the eighth offers no tools, and what the model answers is shown

### Requirement: Static chat agent with a tools' cell
With a tools' cell, the static chat agent SHALL offer `run_js` or
`run_python`, by the language of that cell, and `read_file`, `write_file`
and `list_dir`, all done in that cell. It SHALL take nothing
from that cell on trust: messages of any size, order and number SHALL
neither stop the agent nor pass as the answer to another call. A call without
an answer in 20 s SHALL be answered as an error, and the cell given up.

#### Scenario: A hostile server
- **WHEN** the tools' cell sends answers to calls nobody made, two answers to one, one after its time, or bytes that are no message
- **THEN** the agent drops them, and the conversation goes on

#### Scenario: A file larger than a message
- **WHEN** the model writes a file whose call does not fit one message
- **THEN** it reads the bound and how to write in parts, and parts written with `append` make the whole file

### Requirement: Snippets of JavaScript and TypeScript
The tools' cell SHALL run a snippet in the state the last one left and answer
with what it printed and the value of its last expression, or the one it
returns. A snippet that does not end SHALL be stopped after 10 s, and the model told what was lost.

#### Scenario: An endless loop
- **WHEN** a snippet runs `while (true) {}`
- **THEN** it is stopped, and the next one reads the variables and files from before

#### Scenario: Random numbers of copies
- **WHEN** two chats, or two branches of a fork, draw random numbers and identifiers
- **THEN** they differ

### Requirement: The two ends of a long output
Of an output of more than 4,000 characters the tools' cell SHALL answer with
the first 2,000 and the last 2,000, no character cut in two, and between them
how many are left out and that this is not the whole output. A snippet that
prints nothing and has no value SHALL be answered with words that say so.

#### Scenario: A total after a long list
- **WHEN** a snippet prints 100,000 numbers, one a line, and then a total
- **THEN** the model reads the first numbers, how much is left out, the last numbers and the total

#### Scenario: An error after a long list
- **WHEN** a snippet prints 5,000 characters and then fails
- **THEN** the model reads the error and the last characters printed

### Requirement: Snippets of Python in a tools' cell
The tools' cell SHALL run a Python snippet in the state the last one left and
answer with what it printed and the value of its last expression, or the one
it returns outside any function. A snippet
that does not end SHALL be stopped after 10 s with the state kept, or, where
it cannot be interrupted, with its cell after 20 s; the
model SHALL be told what was lost.

#### Scenario: An endless loop in Python
- **WHEN** a snippet runs `while True: pass`, or the same inside a `try` that catches `Exception`
- **THEN** it is stopped, and the next one reads the variables and files from before

#### Scenario: A snippet that cannot be interrupted
- **WHEN** a snippet stays in one call into C, or catches every exception and goes on
- **THEN** its cell is replaced, the model reads that variables and files are lost, and the next snippet answers

#### Scenario: Random numbers of copies in Python
- **WHEN** two chats, or two branches of a fork, draw from `random`, `secrets`, `uuid` and `ssl`
- **THEN** they differ
