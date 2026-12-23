## MODIFIED Requirements

### Requirement: Loaded snapshots hold no authority
A snapshot loaded from bytes SHALL be placed where the host says, SHALL
get the intersection of its egress and ceiling with its new parent's and
limits that fit its new parent's free budget, and SHALL hold no handle but
those the host binds by label to objects of this kernel. A handle so bound
SHALL have the rights the host states that the file also records, `observe`
if the host states none, and a load that would bind one with no right SHALL
be refused.

#### Scenario: Forged authority
- **WHEN** a snapshot file is changed to claim egress `full`, a 4 GiB limit and handles with every right, and is loaded under a parent with egress `none`
- **THEN** the cell has egress `none`, limits within its parent's budget, and no handle

#### Scenario: Bound at load
- **WHEN** a cell holding a handle labelled `server` is saved, then loaded once without a binding and once with `rhizo load --bind server=S:message`, and each is resumed
- **THEN** the first holds no handle, and the second reaches cell `S` through `/run/rhizo/cell/server`

#### Scenario: A file that asks for more
- **WHEN** a file is changed to record every right under `server`, and is loaded once with `--bind server=S:message` and once with `--bind server=S`, and each is resumed
- **THEN** the first holds `message` on `S` and nothing else, the second `observe` and nothing else, and each `rhizo load` prints the rights the file asked for, by name, and those granted, which are the ones `rhizo grants` then lists

#### Scenario: No right left
- **WHEN** a file that records only `message` under `server` is loaded with `--bind server=S`
- **THEN** the load is refused, naming what the file asked for and what was given, and no cell is loaded
