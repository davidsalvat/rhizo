## ADDED Requirements

### Requirement: One sheet says all a cell gets
`rhizo` SHALL make a cell from a sheet that names its program or image, limits,
network, files, model, skills, children and end. What the sheet leaves out SHALL
be closed or low: no network, files, model or children. A sheet with a line that
is not known SHALL be refused, naming the line.

#### Scenario: Only a program
- **WHEN** a sheet names a program and nothing else
- **THEN** its cell has no network, no files of the owner, no model and no children, and has limits on memory, CPU and time

#### Scenario: An unknown line
- **WHEN** a sheet has a line that `rhizo` does not know
- **THEN** no cell is made and the line is named

### Requirement: An agent from a sheet
A sheet with a model SHALL make an agent that one can talk to, with its skills.
Its cell SHALL reach the model named and nothing else. The card SHALL say when the
model's server is on another computer, and no group's rules SHALL allow such a model
without asking.

#### Scenario: A model of the group
- **WHEN** the rules of a group list a model of this computer and a sheet asks for it
- **THEN** the agent is made without asking, answers with that model, and connects to nothing but the model gate

#### Scenario: What it could not use
- **WHEN** a sheet has a model and also a program, a network or a file
- **THEN** no cell is made, and it is said why

### Requirement: What is approved is what is made
A sheet SHALL be shown with its names resolved to digests and what it left out
filled in. An approval SHALL be of the digest of that, and the cell SHALL be made
from the same bytes. An approval SHALL serve once.

#### Scenario: Changed meanwhile
- **WHEN** a file or a skill of a sheet changes after it was shown, and the owner approves
- **THEN** no cell is made, and the new sheet is shown

### Requirement: Agents propose and do not make
An agent that prepares cells SHALL only propose sheets. No such agent SHALL hold
the right to make cells, to approve, or to change rules. `rhizo` SHALL check each
proposal and make the cell.

#### Scenario: A deceived agent
- **WHEN** a text the agent reads tells it to make a cell with network, and it proposes one in a group without network
- **THEN** no cell is made and the owner gets a card that says "network"

### Requirement: The card shows the sheet
The card SHALL be drawn by `rhizo` from the resolved sheet, with the skills that
ask for each permission and what is outside the rules. An agent's words SHALL be
apart, as text. Only a session opened on this computer SHALL answer it.

#### Scenario: Words that say otherwise
- **WHEN** an agent says "without network" of a sheet that has network
- **THEN** the card shows the network of the sheet, and the words apart

### Requirement: Skills ask and do not give
A skill SHALL be used by the digest of all its files, and SHALL state what it
needs. A cell SHALL get only what its sheet gives. A skill changed in any byte
SHALL be another skill, which rules that name the first do not allow.

#### Scenario: A skill that needs more
- **WHEN** a sheet without network has a skill that asks for it
- **THEN** no cell is made, and the skill and what it lacks are named

#### Scenario: A new version
- **WHEN** a skill in the rules of a group gets one more sentence
- **THEN** the next sheet with it gives a card with what changed

### Requirement: The kernel holds a group's totals
The cells of a group SHALL be children of one cell whose limits on memory, CPU,
sockets, cells and network are the group's. They SHALL hold whatever `rhizo` does.
Stopping the group SHALL end all its cells.

#### Scenario: Two at once
- **WHEN** two sheets, each within the rules, together need more memory than the group has
- **THEN** one cell is made and the other is refused

### Requirement: Rules once, then exceptions
A sheet within its group's rules SHALL be made without asking, with an audit
record. Any other SHALL give a card with only what is outside them, while the rest
of the group goes on. The same difference SHALL NOT be asked again for a day after
a no.

#### Scenario: One line outside
- **WHEN** a sheet passes the rules only in memory
- **THEN** the card shows the memory asked for and the memory allowed, and other sheets go on being made

### Requirement: What is always asked
No rule SHALL allow in advance a key, a file of the owner that they did not give
to the group, a charged or remote model, a volume that exists, a published port,
an image to fetch, or deleting what the group did not make. A sheet with files of
the owner and network SHALL always be asked.

#### Scenario: A program that agents wrote
- **WHEN** a sheet within the rules has a program that agents wrote and whose checks passed
- **THEN** it is made without asking, and with one byte changed it is a file of the owner's, which is asked

#### Scenario: Files and network
- **WHEN** a group's rules allow a file and an address, and a sheet has both
- **THEN** there is a card, which says that the file could leave the computer

### Requirement: Checks are compared, not judged
A new cell that is tested SHALL pass only by checks that `rhizo` runs, with made-up
data, comparing the exit code and the text or file with what was written before.
The agents that build and test SHALL NOT get the owner's data.

#### Scenario: A file of the owner
- **WHEN** a sheet has a file of the owner and the checks have no made-up data for its place
- **THEN** nothing runs, and it is said which file lacks it

#### Scenario: A program that agents write
- **WHEN** an agent writes the checks of a program and another agent writes the program
- **THEN** the checks are kept before the program is begun, the program only once it passes them, and neither agent gets the name or the data of a file of the owner

#### Scenario: From words to a tested program
- **WHEN** the owner asks on the page for a cell that needs a program of its own
- **THEN** agents write its checks and it, the owner sees both with the sheet, and a program that never passes is not kept

#### Scenario: A check without end
- **WHEN** a program does not end within the time of its check
- **THEN** the kernel ends its cell, and the check has failed

#### Scenario: An opinion
- **WHEN** a tester says that a cell works and a check gives another text
- **THEN** the cell has failed

### Requirement: Keeping a cell that works
The owner SHALL be able to keep a sheet they saw, with the programs that agents wrote
for it, and make its cell again after the VM ended. What is kept SHALL have nothing
that the cell held or did, nor what the owner's files hold. A cell made from it SHALL
be approved as any other.

#### Scenario: Kept and made again
- **WHEN** a cell with a program that agents wrote is kept, the VM ends and another begins
- **THEN** the form can be filled in with it, and its card says that the program is written by agents

#### Scenario: A file of the owner
- **WHEN** a sheet with a file of the owner is kept
- **THEN** nothing that the file holds is in what is kept, and its card reads the file again

### Requirement: Cells nobody uses end
A cell made from a sheet SHALL have an end that the kernel holds, and SHALL be
suspended or ended when unused for the time its sheet says. The summary of a group
SHALL come from the audit log and the kernel's figures.

#### Scenario: Nobody there
- **WHEN** `rhizo web` is not running and the end of a cell comes
- **THEN** the cell ends
