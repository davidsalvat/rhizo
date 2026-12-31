# fitted-answers

## ADDED Requirements

### Requirement: Outcome first
The instructions of the static chat agent SHALL ask the model to begin an
answer with a short paragraph that gives its outcome and can be read alone.

#### Scenario: A question with a long answer
- **WHEN** a chat begins
- **THEN** its first request asks for the outcome before the detail

### Requirement: Level of detail of a message
A message to a chat agent SHALL carry a level: quick, normal or detailed. The
agent SHALL tell the model what the level asks for with that message only, and
the user's words SHALL be shown without it. Another level SHALL be refused.

#### Scenario: In a hurry
- **WHEN** a user sends a message at the quick level
- **THEN** the model is asked for the outcome alone, and what it read before stays the same

### Requirement: Folded detail
At the quick level the page SHALL fold what follows the first paragraph of an
answer that has ended, saying how much it is. An answer without a short first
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
