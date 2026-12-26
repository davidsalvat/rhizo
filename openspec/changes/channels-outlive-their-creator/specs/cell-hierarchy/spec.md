## ADDED Requirements

### Requirement: Channels whose creator ended
A channel SHALL outlive the cell that made it while another cell holds an
end. Its room SHALL then count against the memory limit of that cell's
parent, or of the next ancestor up if the parent ended too, from the moment
that ancestor has the ended cell's limit back until the channel ends. A
suspended cell SHALL go on counting the channels it made.

#### Scenario: Children that leave channels
- **WHEN** a cell with a 16 MiB memory limit makes children one after another, each of which opens channels, gives it the ends and ends
- **THEN** it is refused more once its own memory and the room of those channels reach 16 MiB, and gets the room back once it closes the ends

#### Scenario: The parent keeps its limit
- **WHEN** a child whose channels are held by others ends while a cell without a limit takes all the memory it can
- **THEN** the parent can still use all of its limit but the room of those channels

#### Scenario: A suspended creator
- **WHEN** a cell that made a channel two others use is suspended, one of them sends, and both close their ends
- **THEN** the message arrives before that, and the cell has the channel's room back once it is resumed

#### Scenario: The host takes a channel back
- **WHEN** a channel counts against a cell because its child ended, cells outside its subtree hold both ends, and the host revokes their handles on it
- **THEN** the ends are closed and the cell has the channel's room back

### Requirement: Channels nobody counts any more
A channel whose creator ended SHALL take no more messages if the creator was
a root, or if the ancestor that would count it is a template: a
send, one that waits for room included, SHALL fail with `EPIPE`. The messages
that wait SHALL still be delivered, followed by end of file.

#### Scenario: A root that ended
- **WHEN** a root makes a channel between two other cells, one of them sends a message, and the root ends
- **THEN** the other still reads the message and then end of file, and a send on either end fails with `EPIPE`
