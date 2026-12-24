## ADDED Requirements

### Requirement: Refused forks say what they need
A fork refused because its children's memory limits do not fit SHALL say how
much memory they need, for all and for each, and how much is left. `rhizo
chat` SHALL add what makes room, and the conversation SHALL go on.

#### Scenario: More branches than the VM holds
- **WHEN** someone types `/fork 8` in a chat whose agent has a limit of 64 MiB, in a VM of 256 MiB
- **THEN** the chat says that 8 children need 512 MiB, how much is left, and to make fewer branches or start a larger VM, and the next message is answered
