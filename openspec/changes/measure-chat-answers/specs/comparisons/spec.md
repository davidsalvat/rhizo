# comparisons

## ADDED Requirements

### Requirement: Answers of a model with a chat's tools
`cargo xtask questions` SHALL ask a real model the same fixed tasks several
times, each time in a new conversation of `rhizo chat`, with two sides that
differ only in the language of the tools or in the instructions the agent
gives.

#### Scenario: Two texts of instructions
- **WHEN** a user gives two files of instructions
- **THEN** every task is asked as often with one as with the other, and a table shows both sides and whether a difference is shown

#### Scenario: One text alone
- **WHEN** a user gives one text and one round
- **THEN** every task is asked once, the time it takes is told before the first one, and nothing is compared

#### Scenario: A run that is stopped
- **WHEN** the command is stopped and started again with the same model and instructions
- **THEN** it goes on after the last conversation that ended, and asks none of those again

#### Scenario: Instructions that are not the expected ones
- **WHEN** the agent's system message does not end with the instructions the command knows
- **THEN** the command stops before it asks anything, and says so

### Requirement: What is counted of a model's answers
The command SHALL check each answer by a program. It SHALL report for each side
the right answers, the time, the tokens where the model's server counts them,
the requests to the model, the repeated calls and the failures. It SHALL call
one side better only by a rule fixed before the run.

#### Scenario: A task that went wrong
- **WHEN** an answer is not right
- **THEN** a file holds every request and answer of that conversation, and the table says where

#### Scenario: Sides that are close
- **WHEN** one side is better in 8 tasks and the other in 2
- **THEN** the table says that no difference is shown
