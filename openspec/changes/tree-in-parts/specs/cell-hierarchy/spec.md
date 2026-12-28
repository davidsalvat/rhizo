## ADDED Requirements

### Requirement: Closing subtrees
A kill or suspend of a subtree, and the end of a cell with descendants,
SHALL mark the subtree's top closing until they are done. No cell of a
closing subtree SHALL run later than one time slice after the mark.
Whatever the subtree's cells do, the kill, suspend or end SHALL finish,
a kill leaving no cell of the subtree in the tree.

#### Scenario: Other domains keep their time
- **WHEN** the host kills a subtree of 4,000 cells while a cell of another domain counts its time slices
- **THEN** that cell keeps getting slices throughout the kill

#### Scenario: A gang under a closing top
- **WHEN** a subtree whose cell runs threads on two CPUs is suspended
- **THEN** no thread of it runs one time slice after the suspend began, and the snapshot holds every thread

#### Scenario: A cell that exits above thousands of cells
- **WHEN** a cell with 4,000 descendants exits, its children's policy being `cascade`, while a cell of another domain counts its time slices
- **THEN** every descendant ends, and that cell keeps getting slices throughout

### Requirement: Cells below one that ended
The descendants of a cell that ended SHALL stop at its end, but for the
time slice each is in, or, if there is no memory to hold them stopped,
once they are counted. Those promoted SHALL run again, whatever ends
meanwhile. What came for them while they stood still SHALL reach them,
sleeps and deadlines SHALL count that time, and it SHALL NOT count as CPU
time they used. A cell that was to be promoted and is not SHALL end, with
an audit record that says why.

#### Scenario: A promoted cell misses nothing
- **WHEN** a cell with thousands of descendants exits, and a child of it that will be promoted is sent a signal, and another's sleep ends, before they run again
- **THEN** once promoted the first ends its wait with that signal, the second's sleep is over, and neither used CPU time meanwhile

#### Scenario: An ancestor killed meanwhile
- **WHEN** the ancestor a promoted cell goes to is killed before that cell runs again
- **THEN** the cell is promoted out of it too, and runs

#### Scenario: Handles that would leave a ceiling
- **WHEN** a cell with thousands of descendants exits, and a handle on a child to be promoted would then break an exposure ceiling
- **THEN** that child ends with its subtree, without running again, and the audit log says why

### Requirement: A closing subtree keeps its shape
No child, module or copy SHALL be made in a closing subtree, nothing
SHALL move into it or out of it but by the kill, suspend or end that
closes it, and its limits, egress and CPU sets SHALL NOT change: each
is refused, a cell's request with `EAGAIN`. A cell of the subtree that
ends meanwhile SHALL be reported ended as usual; its policy for its
children SHALL apply when the kill, suspend or end reaches it.

#### Scenario: A cell forking in a loop under a killed top
- **WHEN** the host kills a subtree of 4,000 cells, one of which forks in a loop
- **THEN** its forks are refused with `EAGAIN` from the mark on, the kill ends, and no cell of the subtree is left in the tree

#### Scenario: A parent that exits under a suspended top
- **WHEN** a cell whose child has the policy `promote` exits while its subtree is being suspended
- **THEN** its end is reported, the child is not promoted until the suspend reaches its parent, then it is a root, suspended, and its snapshot is in the reply

#### Scenario: A cascading child under a suspended top
- **WHEN** a cell whose child has the policy `cascade` exits while its subtree is being suspended
- **THEN** the child and its subtree end once the suspend reaches the parent, and the reply lists them as ended, without their snapshots
