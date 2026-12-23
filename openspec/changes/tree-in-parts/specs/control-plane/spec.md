## ADDED Requirements

### Requirement: Subtree kill and suspend in parts
`kill --tree` and `suspend --tree` SHALL be done in parts, each under
10 ms, while the control kernel keeps answering requests and other cells
keep running; the reply SHALL come when the last part ends. A suspend
SHALL return the subtree as it was when it began: every cell it
suspended, while each cell whose suspend is refused runs again
afterwards.

#### Scenario: Requests during a long kill
- **WHEN** the host kills a subtree of 65,000 cells and sends `ps` meanwhile
- **THEN** `ps` is answered before the kill ends, listing the cells not yet reached under a closing top

#### Scenario: Suspend of a subtree whose cells make children
- **WHEN** the host suspends a subtree of 300 cells whose cells try to make children while it goes on
- **THEN** it returns exactly the 300 cells it began with, and every attempt after it began was refused

#### Scenario: A cell that cannot be suspended
- **WHEN** the host suspends a subtree one of whose cells holds a handle's `O_PATH` descriptor
- **THEN** the reply lists every other cell as suspended, and that cell runs again once the suspend has ended

### Requirement: Subtree operations that meet
A kill of a subtree that holds one being killed or suspended SHALL take
it over. A kill inside a subtree being suspended SHALL be done by that
suspend. Any other kill or suspend of a subtree that meets one in
progress SHALL be refused as busy.

#### Scenario: A kill from above during a suspend
- **WHEN** the host kills a cell while a suspend of a subtree below it is in progress
- **THEN** the suspend is answered that a kill ended it, the kill's reply comes once every cell of the subtree has ended, the suspended ones among them, and the tree holds none of them

#### Scenario: A second suspend below
- **WHEN** the host suspends a cell inside a subtree being suspended
- **THEN** it is refused as busy and the first suspend goes on
