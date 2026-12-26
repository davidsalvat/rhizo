## ADDED Requirements

### Requirement: Channels of modules that ended
The room of a channel made by a module that ended SHALL count against the
module budget the module's limit goes back to, until the channel ends, and
not against what the module's parent may use itself. If that parent ends
too, the room SHALL go with its limit, as that of the channels it made.

#### Scenario: Modules that leave channels
- **WHEN** a cell adds modules one after another, each of which makes channels, gives it the ends and ends
- **THEN** an `add` is refused once the room of those channels and the module's limit exceed the module budget, the cell can still use all of its own memory, and the `add` succeeds once the cell closes the ends
