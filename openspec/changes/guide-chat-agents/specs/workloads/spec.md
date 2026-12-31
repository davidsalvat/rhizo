# workloads

## ADDED Requirements

### Requirement: Instructions of the chat agent by model
The static chat agent with tools SHALL give the model the instructions made
for it, chosen by its name, and the general ones to any other. They SHALL
name no tool that the agent does not offer.

#### Scenario: A model with instructions of its own
- **WHEN** the model's name holds "gpt"
- **THEN** its requests begin with the instructions for that family, and those of another model with the general ones

### Requirement: Repeated tool calls
The static chat agent SHALL tell the model when a call and its result are
equal to earlier ones of the same message, and SHALL NOT run a third one. The
same call with another result SHALL NOT count as a repetition.

#### Scenario: The same call for the third time
- **WHEN** the model makes one call three times and it gave the same result twice
- **THEN** it does not run again, the model reads why, and its way is reviewed

### Requirement: Review of the way taken
At a soft limit that depends on what the model expects to need and on the
calls that failed or were repeated, the static chat agent SHALL ask the model
once, apart from the conversation, to challenge the way taken without
answering the task. The conversation SHALL go on with that review, marked as
not from the user. A message SHALL have two at most.

#### Scenario: Stuck in one way
- **WHEN** the model's calls fail one after another
- **THEN** a review comes before that of a task that goes well, and the model goes on with it

#### Scenario: A review that is of no use
- **WHEN** the review fails, is empty or calls a tool
- **THEN** no tool runs for it, and the conversation goes on without it

#### Scenario: Whoever reads sees it
- **WHEN** the model reviews its work
- **THEN** the page shows the review as the model's own, folded with the thoughts and steps, and the terminal says that there is one

### Requirement: Hard limit of a message
The static chat agent SHALL send the model no more requests for a message than
its limit, 30 unless the user gives another, reviews included. The last one
SHALL offer no tools and ask what was done, what is missing and what is next.

#### Scenario: The limit is reached
- **WHEN** the model goes on calling tools until the last request
- **THEN** the user reads an answer with what there is and what is missing

#### Scenario: Another limit
- **WHEN** `rhizo chat` or `rhizo web` gets `--steps 8`
- **THEN** each message has 8 requests at most, and a number under 4 or over 200, or `--agent python` beside it, is refused before a cell starts

### Requirement: Answers that do not end
The static chat agent SHALL stop an answer whose end is the same piece again
and again, in its text or its thinking, and ask the model once more for the
message, saying why. The second one SHALL be left as the answer without what
repeats. It SHALL also stop an answer that comes in pieces at 128 KiB of text
and thinking. The user SHALL read that it was stopped.

#### Scenario: Zeros without end
- **WHEN** a model writes the zeros of a number and does not stop
- **THEN** it is stopped after some 4 KiB of them, the user reads so, and the model is asked for a shorter answer

#### Scenario: Much alike
- **WHEN** an answer is a table of 2,000 rows that differ only in their number
- **THEN** it is shown whole

### Requirement: Answers that are none
The static chat agent SHALL ask the model once more, saying why, for an
answer that is empty or that the model's server ended because it repeated. A
message SHALL have one such try, an answer stopped for going round included.

#### Scenario: The server stops it first
- **WHEN** the model's server ends an answer with "token repeat limit reached"
- **THEN** the model is asked once more, and the user gets that answer

#### Scenario: Empty twice
- **WHEN** a model answers nothing twice in a message
- **THEN** the user reads that there is no answer

### Requirement: The agent's notes stay in the turn
What the static chat agent tells the model after a tool's result SHALL go at
the end of that result, marked as not from the user, and not in a message in
the user's place.

#### Scenario: A review in the middle of a task
- **WHEN** the way of a long task is reviewed after a tool's result
- **THEN** the next request has as many messages of the user as before, and the review at the end of the last result

### Requirement: Reasoning is not the answer
The instructions of the static chat agent with a tools' cell SHALL ask the
model to keep its reasoning in its thinking, and to say in its answer what it
rounded, left out or took for granted.

#### Scenario: A model that thinks aloud
- **WHEN** a chat with a tools' cell begins
- **THEN** its first request asks for both
