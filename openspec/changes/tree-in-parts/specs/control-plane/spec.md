## ADDED Requirements

### Requirement: Subtree kill and suspend in parts
`kill --tree` and `suspend --tree` SHALL be done in parts while the
control kernel keeps answering requests and other cells keep running;
no part SHALL go on to another cell after 5 ms, and one cell's own end
or suspend SHALL NOT be split. The reply SHALL come when the last part
ends.

#### Scenario: A kill beside many small ends
- **WHEN** the host kills a subtree of 4,000 cells while, in another domain, cells keep exiting above one child each
- **THEN** the kill ends in as many parts as it takes alone, give or take one

#### Scenario: Requests during a long kill
- **WHEN** the host kills a subtree of 65,000 cells and sends `ps` meanwhile
- **THEN** `ps` is answered before the kill ends, listing the cells not yet reached under a closing top

### Requirement: A subtree suspended as of one moment
`suspend --tree` SHALL return the subtree as it was when it began, but
for cells then running on other CPUs, which may run up to one time
slice more: every cell it suspended. Each cell whose suspend is refused
SHALL run again once it has ended.

#### Scenario: Suspend of a subtree whose cells make children
- **WHEN** the host suspends a subtree of 300 cells whose cells try to make children while it goes on
- **THEN** it returns exactly the 300 cells it began with, and every attempt after it began was refused

#### Scenario: A cell that cannot be suspended
- **WHEN** the host suspends a subtree one of whose cells holds a handle's `O_PATH` descriptor
- **THEN** the reply lists every other cell as suspended, and that cell runs again once the suspend has ended

### Requirement: Subtree operations that meet
A kill or suspend of a subtree SHALL refuse growth inside it at once
and SHALL wait for those already in progress inside it before it stops
its cells; they finish
with their usual reply. Inside a subtree being suspended, a kill SHALL
proceed and the suspend SHALL wait for it; the cells it ended SHALL NOT
be in the suspend's reply. Any other kill or suspend inside a subtree
in progress SHALL be refused as busy.

#### Scenario: A kill from above during a suspend
- **WHEN** the host kills a cell while a suspend of a subtree below it is in progress
- **THEN** the suspend is answered with what it suspended, the kill's reply comes once every cell of the subtree has ended, the suspended ones among them, and the tree holds none of them

#### Scenario: A kill inside a suspend
- **WHEN** the host kills a cell inside a subtree being suspended
- **THEN** the kill ends that cell's subtree, and the suspend's reply lists none of its cells

#### Scenario: A second suspend below
- **WHEN** the host suspends a cell inside a subtree being suspended
- **THEN** it is refused as busy and the first suspend goes on
