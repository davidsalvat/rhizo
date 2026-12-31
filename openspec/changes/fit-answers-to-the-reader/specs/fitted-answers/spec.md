# fitted-answers

## ADDED Requirements

### Requirement: Outcome first
The instructions of the static chat agent SHALL ask the model to begin an
answer with a short paragraph that gives its outcome and can be read alone.

#### Scenario: A question with a long answer
- **WHEN** a chat begins
- **THEN** its first request asks for the outcome before the detail

### Requirement: What the model cannot know
An agent of `rhizo chat` SHALL be told to say when an answer may have changed
since its model learned it and was not looked up, and to make up no figures.

#### Scenario: The latest version of something
- **WHEN** a user asks which version of a program is the latest, and the agent
  has no network
- **THEN** its instructions ask it to say until when it knows

### Requirement: What was asked
The agent SHALL be told to take a question in its plainest sense, to read again one that
has no answer as it was read, and to keep to the step and the range that were asked, or to
begin with why it cannot. It SHALL be told to quote only words that it knows, to name a
source only if it read it, to explain with the idea and an example first, and to write
alone what a few sentences answer. On the page it SHALL be told what day it is.

#### Scenario: Twice the age
- **WHEN** a user of 10 asks how old a brother of 8 will be "when I am double"
- **THEN** the instructions ask for the reading that has an answer, and for the other in one line

#### Scenario: A step that was not given
- **WHEN** figures are asked for every two years, and the model has them every five
- **THEN** the instructions ask for the answer to begin with that

### Requirement: Language of an answer
An agent of `rhizo chat` SHALL be told to answer in the language of the user's
last message. On the page it SHALL be told so again after each message, for all
of the answer: its titles, the names of its slides and the words in its
drawings.

#### Scenario: A question that is not in English
- **WHEN** a user of the page asks something in Spanish
- **THEN** the model reads after the message that all of the answer is to be in
  that language, though its instructions and their examples are in English

### Requirement: Level of detail of a message
A message to a chat agent SHALL carry a level: quick, normal or detailed. The
agent SHALL tell the model what the level asks for with that message only, and
the user's words SHALL be shown without it. Another level SHALL be refused.

#### Scenario: In a hurry
- **WHEN** a user sends a message at the quick level
- **THEN** the model is asked for the outcome alone, and what it read before stays the same

### Requirement: Folded detail
At the quick level the page SHALL keep folded what follows the first paragraph
of an answer, saying how much it is, and SHALL NOT fold by itself what was shown. An answer without a short first
paragraph SHALL be shown whole.

#### Scenario: A model that ignores the form
- **WHEN** an answer has one long paragraph
- **THEN** it is shown whole at every level

### Requirement: What no level hides
The page SHALL show at every level, outside what is folded, corrections, the
agent's own lines, and cards that wait for an answer.

#### Scenario: An answer that was cut
- **WHEN** the agent stops an answer at the quick level
- **THEN** the line that says so is shown without unfolding anything

### Requirement: Corrections
When a model marks a correction of an earlier answer, the page SHALL show what
was wrong and what is right over the new answer, in words and not by colour
alone, and SHALL mark the answer before it, whose text stays.

#### Scenario: A wrong figure
- **WHEN** an answer begins with the mark of a correction
- **THEN** the page shows both figures over it, and the answer before it says that it was corrected and links to it

### Requirement: What to explain
At the quick level the page SHALL offer below an answer up to three things to
explain, written by the model with that answer. An explanation SHALL be made in
a copy of the task's cell, SHALL be shown apart from the thread, and SHALL be
given to the task's agent only if the user pins it.

#### Scenario: How it got there
- **WHEN** the user presses an option and then writes another message
- **THEN** the explanation is shown under its answer, and the task's agent is not told of it

#### Scenario: Pinned
- **WHEN** the user pins the explanation before writing
- **THEN** it goes with that message, marked as something the user read

### Requirement: Going deeper into what one points at
The page SHALL let the reader ask for an explanation of any text they select in an
answer, and with one press of a term in bold, a name in a table or a part of a
drawing. The explanation SHALL come under the paragraph it is about, SHALL fold,
and SHALL stay out of the conversation unless it is pinned.

#### Scenario: A term that is not known
- **WHEN** a reader presses a term in bold in an answer and asks to explain it
- **THEN** the explanation comes under that paragraph, what is above does not
  move, and the task's agent is asked nothing

#### Scenario: Deeper
- **WHEN** a reader asks about a word within an explanation
- **THEN** a second one opens in it, and the way back to the first is shown

### Requirement: What to say next
The page SHALL show in an empty message box the reply that the model suggests.
Tab SHALL write it there and SHALL NOT send it. The page SHALL NOT suggest a
reply in a task where a card waits for an answer.

#### Scenario: Two presses
- **WHEN** a suggestion is shown and the user presses Tab, then Enter
- **THEN** the first writes it and the second sends it
