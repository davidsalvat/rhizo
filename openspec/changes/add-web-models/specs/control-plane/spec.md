## MODIFIED Requirements

### Requirement: State after down
After `rhizo down` the state directory SHALL hold only `console.log`, the
last VM's console, and what outlives every VM: `audit/`, the audit log;
`groups/`, the rules of groups; `images/`, the images the operator let run;
`requests/`, the lockfiles taken; `proxy/`, the package proxy's log and cache;
and `gate/` with `gate.port`, by which an agent saved and loaded later finds its
model. `rhizo up` SHALL first remove what an earlier server left there but those.

#### Scenario: Down
- **WHEN** the `control` test step runs `rhizo down`
- **THEN** the state directory holds only `console.log` and, of what outlives a VM, the directories the step used
