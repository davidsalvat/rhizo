## ADDED Requirements

### Requirement: Words as they come
An agent SHALL print each piece of a model's answer when it comes. `rhizo web`
and `rhizo chat` SHALL show it without waiting for the end of the line or of the
answer. What is shown at the end SHALL be the same however the answer was cut
into pieces.

#### Scenario: A slow model
- **WHEN** a model sends five words with a second between them
- **THEN** the first is seen before the last is sent

#### Scenario: Any cut
- **WHEN** the same answer comes in pieces of one byte and in one piece
- **THEN** both conversations end the same

### Requirement: One shape for every model
The gate SHALL give agents the pieces of an answer in one shape, whichever name
the model's server has for its thinking, and SHALL give the thinking back to that
server with the name it uses. A model that sends no thinking SHALL look as it did
before.

#### Scenario: Two servers
- **WHEN** two servers send the same thinking, one as `reasoning` and one as `reasoning_content`
- **THEN** the agents get the same bytes, and each server gets it back with its own name

#### Scenario: A server that answers whole
- **WHEN** the server does not send its answer in pieces
- **THEN** the agent gets it, as one

### Requirement: Thinking told apart
What a model wrote before its answer SHALL be marked as its thinking. The page
SHALL show it only when opened, as text and with words that say what it is, while
it comes and afterwards. `rhizo chat` SHALL say that the model is thinking, and
not show it.

#### Scenario: Opened while it comes
- **WHEN** a person opens "Thinking" before the answer begins
- **THEN** they see what was thought until then and what follows, and it stays open when the answer begins

#### Scenario: Thinking with markup
- **WHEN** the thinking holds tags, scripts and marks
- **THEN** they are shown as they were written, and nothing is loaded nor made of them

### Requirement: Thinking and the conversation
An agent SHALL give the model its thinking back with the tool calls it led to,
until the turn's answer, and SHALL NOT send it afterwards.

#### Scenario: A tool call and another question
- **WHEN** a model thinks, calls a tool, answers, and gets another question
- **THEN** the request with the tool's result has the thinking, and that of the next question has none

### Requirement: An answer without end
The thinking, the text and the calls of an answer SHALL have a bound together, at
the gate and in the agent. Thinking of answers that ended SHALL be dropped from a
task before anything that was said.

#### Scenario: A model that repeats itself
- **WHEN** a model sends words without end
- **THEN** the answer ends at the bound, the agent says why, and takes another question

#### Scenario: Much thinking
- **WHEN** a task's thinking takes more than the page keeps
- **THEN** the oldest thinking is gone, and all that was said is there

### Requirement: An answer cut half way
An agent SHALL ask again, once, when a connection ends before any byte of an
answer, and never after it. What was shown SHALL stay, with words that say that
it was cut. No tool call that did not come whole SHALL be made.

#### Scenario: Cut in the text
- **WHEN** the connection ends after some words
- **THEN** they stay, the agent says that the answer was cut, the model gets no second request, and the next question goes without them

#### Scenario: Cut in a call
- **WHEN** the connection ends within the arguments of a tool call
- **THEN** no tool runs
