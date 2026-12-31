## ADDED Requirements

### Requirement: One list of what waits for the user
The page SHALL show, over all tasks, what waits for its user: modules and cells
that wait for an answer, tasks whose agent did not start or ended, and answers
not seen. Each SHALL have its task's name, one reason and how long it has
waited. They SHALL be in that order, and among equals the longest wait first. A
task SHALL have one row at most.

#### Scenario: Three tasks
- **WHEN** one task has an answer not seen, a later one did not start, and a cell of a third asks for a module
- **THEN** the list has the third, the second and the first, each with its reason and time

#### Scenario: Nothing waits
- **WHEN** each answer was seen and nothing else waits
- **THEN** the list says so in one line

#### Scenario: Set aside
- **WHEN** an idea that was set aside has an answer not seen
- **THEN** the list does not have it

### Requirement: Dealt with where it is
Opening a row SHALL show its task at what the row is about. A row SHALL go once
that no longer waits, whoever dealt with it. Rows SHALL NOT change places while
the pointer or the focus is on the list.

#### Scenario: An answer
- **WHEN** the row of an answer is opened
- **THEN** the task is shown at that answer, and the row goes

#### Scenario: From a terminal
- **WHEN** `rhizo deny` answers a request that the list has
- **THEN** its row goes

#### Scenario: A hostile name
- **WHEN** a cell asks for a module whose label holds marks and line ends
- **THEN** the row shows them as text, in one line

### Requirement: Modules approved from the page
The page SHALL show all that approving a module grants, as `rhizo approvals`
does. Only who may administer SHALL approve or deny. An approval SHALL be
confirmed, SHALL be refused if what waits is not what was shown, and SHALL be
recorded in the audit log before it is done.

#### Scenario: Approved
- **WHEN** the user reads a request, approves it and confirms
- **THEN** the cell gets its module, and the audit log has who asked for what

#### Scenario: Another request in its place
- **WHEN** what waits changed after it was shown, and it is approved
- **THEN** it is refused, and the page shows what waits now

#### Scenario: From the network
- **WHEN** a session of another computer approves
- **THEN** it is refused with 403, and the page says where to do it
