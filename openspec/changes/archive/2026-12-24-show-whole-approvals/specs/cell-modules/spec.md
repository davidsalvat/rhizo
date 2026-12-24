## ADDED Requirements

### Requirement: An approval shows all it grants
An approval request SHALL show its approver the module's name, version and
digest, whether it is unsigned, the label, the egress, the limits the child
will have, the module policy delegated to it, and, for a file-only module,
the module it goes into.

#### Scenario: Delegated policy
- **WHEN** an agent asks for an unsigned module with 512 MiB of memory and a policy that lets it add `requests`
- **THEN** `rhizo approvals` shows its digest, that it is unsigned, the 512 MiB and the policy

### Requirement: The operator's answer names what was shown
An approval by the operator SHALL carry what the operator was shown, and the
kernel SHALL make the child only if it is the request that waits under that
number. Otherwise it SHALL refuse the answer and leave the request waiting.

#### Scenario: Another request under the number
- **WHEN** the host approves a number with the contents of another request
- **THEN** the kernel refuses the answer, makes no child, and the request still waits

### Requirement: An approval holds once
An approval SHALL be spent by the one add it answers, whether or not its
child could be made, and SHALL serve no later add, of that cell or of a copy.

#### Scenario: The same add again
- **WHEN** an approved add makes no child, as the module was loaded again meanwhile, and the cell asks for the same add
- **THEN** the add waits for a new approval, which shows the module's new digest

#### Scenario: The same module again
- **WHEN** an approved add makes its child, and the cell asks for the same module under another label
- **THEN** the add waits for a new approval

#### Scenario: The same answer again
- **WHEN** the host sends an approval a second time
- **THEN** the kernel refuses it, as no such request waits
