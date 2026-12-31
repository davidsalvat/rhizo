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
