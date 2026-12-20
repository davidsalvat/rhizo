# Spec Delta

## MODIFIED Requirements

### Requirement: Bounded input requests
The protocol's version SHALL be 4. An `input` request carrying more than
64 KiB SHALL be refused as too large, and its decoding, like that of every
request, SHALL never panic nor allocate more than the frame's bytes.

#### Scenario: Oversized or malformed input
- **WHEN** the kernel receives an `input` request of 64 KiB plus one byte, or one whose length exceeds its payload
- **THEN** it refuses it and keeps serving

#### Scenario: Malformed load
- **WHEN** a `load` request carries a template flag other than 0 or 1
- **THEN** decoding refuses it

#### Scenario: Malformed tree request
- **WHEN** the kernel receives a `run` naming an unknown parent, an egress rule with a prefix over 32, or a `grant` with unknown rights
- **THEN** it refuses it with the reason and keeps serving

### Requirement: State after down
After `rhizo down` the state directory SHALL hold only `console.log`, the
last VM's console, and `audit/`, the audit log, which outlives every VM;
`rhizo up` SHALL first remove what an earlier server left there but those
two.

#### Scenario: Down
- **WHEN** the `control` test step runs `rhizo down`
- **THEN** the state directory holds only `console.log` and `audit`

## ADDED Requirements

### Requirement: Protocol versions on both sides
The kernel's hello SHALL name its protocol version. `rhizo` SHALL speak
the current version and the one before it, and SHALL refuse a kernel of
any other version with a message naming both versions and how to
upgrade (save the cells, `rhizo down`, `rhizo up` with the new kernel,
`rhizo snapshot upgrade`, load).

#### Scenario: Old kernel
- **WHEN** `rhizo` meets a kernel two protocol versions older
- **THEN** it talks to no cell and prints both versions and the upgrade steps

### Requirement: The deny floor from `rhizo up`
`rhizo up` SHALL send the kernel its deny floor (`floor`, protocol version
4) after the hello and before any cell starts: the `--deny CIDR` rules,
and carved out of the host's own addresses the `--model HOST:PORT`
endpoint and each `--allow-host-port PORT`, as exact TCP endpoints, at
most 64 of each. The kernel SHALL refuse it from a scoped client and
SHALL audit every floor it is given.

#### Scenario: Host service and model endpoint
- **WHEN** the `control` test step runs `rhizo up --model` and a cell with egress `any:0.0.0.0/0:0-65535` connects to another service on the host and to the model endpoint
- **THEN** the first fails with `EACCES`, the second connects, and `rhizo audit tail` shows the refusal as `egress-denied`

### Requirement: Model endpoints named by clients
A client giving a cell `--egress model` for an endpoint the deny floor
does not carve out yet (`rhizo chat --llm`, `rhizo run python-agent
--llm`, `--egress model --llm`) SHALL carve out exactly that endpoint
first, and the kernel SHALL audit the new floor.

#### Scenario: Chat against another endpoint
- **WHEN** a cell is run with `--egress model --llm` naming a host port the floor holds
- **THEN** it connects there, and `rhizo audit tail` shows a `floor` record carving that endpoint out

### Requirement: Tree under control
`run`, `load` and the fork of a template SHALL take a parent, a label,
limits (CPU weight and cap among them), an egress policy and ceiling
(egress `none` when not given), a policy for when the parent ends and a
CPU set; `list` SHALL give each
cell's parent, domain root and label, and `rhizo ps --tree` SHALL show
the tree. `rhizo chat` and agent templates SHALL pass `--egress model`.

#### Scenario: A small tree
- **WHEN** the host runs an agent, two helpers under it with egress `none`, and lists the cells
- **THEN** `rhizo ps --tree` shows both helpers indented under the agent with their egress and limits

### Requirement: Output with the start
`run` and `fork` SHALL take a `watch` flag: with it, the output of the
cells they make SHALL stream to the same request right after its reply,
then their ends, as an `output` request would, so that a new cell's first
output costs one round trip (recommendation 1 of design D8 of
`control-over-vsock`). `rhizo run` without `--detach` SHALL use it with a
kernel of protocol 4.

#### Scenario: Run and watch
- **WHEN** the host runs `hello` with the flag and sends no `output` request
- **THEN** it receives the reply, then `hello`'s output and its end, all under the identifier of the `run`

### Requirement: Tree operations from the host
The host SHALL be able to re-parent a cell or make it a root, narrow or
set its egress and limits, kill, suspend or resume a whole subtree, and
grant, list and revoke handles (`rhizo reparent`, `policy`, `grant`,
`grants`, `revoke`, and `--tree` on `kill`, `suspend` and `resume`).

#### Scenario: Grant and revoke from the host
- **WHEN** the host grants a channel between two cells, they exchange a message, and the host revokes it
- **THEN** the message arrives, and after the revocation both ends read end of file

### Requirement: Saving a subtree
`rhizo save --tree N FILE` (protocol 4: `save` with its tree flag,
written only when set) SHALL send one bundle of cell `N`'s subtree, every
cell of which SHALL be suspended: each member's snapshot with the member
it is placed under, and the channels both of whose ends members hold,
with their queued messages, leaving the cells as they were. A subtree
holding a running cell or a template SHALL be refused, saying which.

#### Scenario: A running member
- **WHEN** `rhizo save --tree` names a cell whose child runs
- **THEN** it is refused, naming the child, and no file is written

### Requirement: Saving with views
`rhizo save --with-views N FILE` (protocol 4: `save` with its flag set to
views) SHALL send the snapshot of suspended cell or template `N` with
each live view it receives exported as a snapshot view of the volume as
it is then, read-only at the same path, and no record of the live view.
A plain `rhizo save` SHALL keep the live mounts by label only, so the
file, loaded, holds them as empty directories; the files of a volume the
cell owns SHALL be in its file either way.

#### Scenario: A viewer saved with its views
- **WHEN** a cell receiving a live view is suspended and saved with `--with-views`, and the file is loaded and resumed
- **THEN** it reads the view's files as they were at the save and cannot write them, and a plain save of it loads with the mount point empty

### Requirement: Loading a subtree
`rhizo load FILE` of a bundle SHALL load it whole or not at all, as
running cells: its root the root of a new domain, every other member
under its parent with its recorded limits and its policies narrowed to
its parent's, the channels between members made again with their
messages, each end granted by the host to the member that held it, and
no other handle. A bundle SHALL NOT be loaded as a template, under a
parent or with bindings.

#### Scenario: A parent and its child travel whole
- **WHEN** the `control` test step suspends a cell and its child, joined by a host channel with a message queued on it, saves them with `rhizo save --tree`, kills them and loads the file
- **THEN** `rhizo load` names two running cells, `rhizo ps --tree` shows the second under the first, the child reads the queued message, and its answer reaches the parent over the channel

#### Scenario: Refused bundles
- **WHEN** `rhizo load` is given that bundle with `--template`, or with one byte changed
- **THEN** each is refused with the reason, and no cell is loaded

### Requirement: Publishing templates
`rhizo publish T [--attest]` (protocol 4, request `publish`) SHALL make
template `T` a public object whose copies placed in any domain share its
frames, refused for a template whose cell reached the network card
unless `--attest` is given, and `rhizo withdraw T` (request `withdraw`)
SHALL end that: later copies placed outside its domain are full copies,
and its frames stay until its last copy ends. A client scoped to a
subtree SHALL be refused both.

#### Scenario: Publish and copy
- **WHEN** the host publishes a template and places a copy of it under a cell of each of two other domains
- **THEN** both copies share the template's frames, and after `withdraw` a third copy placed in a third domain shares none while the two run on

### Requirement: Shipped file sets published at start
The file sets the control kernel ships SHALL be published when it
starts, so that the first cell to use one tells no other domain anything.

#### Scenario: Two domains run a dynamic program
- **WHEN** cells of two domains run the dynamically linked `hello` of the shipped set
- **THEN** each maps its libraries' pages on the frames published at start

### Requirement: Scoped host access
`rhizo scope N --socket PATH` SHALL serve on PATH requests limited to
`N`'s subtree: the kernel SHALL refuse any whose target is outside it,
that moves a cell out of it, or that widens a policy or a limit.

#### Scenario: Out of scope
- **WHEN** a client of a socket scoped to cell 3 kills cell 3's child, then asks to kill cell 9 of another domain
- **THEN** the first succeeds and the second is refused, and cell 9 runs on

### Requirement: Audit log
The kernel SHALL send the host an audit record, with a sequence number,
for each grant, revocation, re-parent, promotion, policy or limit change,
cell creation and end, egress denial and refused tree request; the host
SHALL append each to its audit log with the hash of the record before it,
and `rhizo audit verify` SHALL detect a changed, removed or missing
record.

#### Scenario: Tampered log
- **WHEN** a grant, a revocation and an egress denial are logged and one record is then edited
- **THEN** `rhizo audit tail` shows the three, and `rhizo audit verify` names the edited record

### Requirement: Audit records are never lost silently
The kernel SHALL keep at most 64 KiB of audit records the host has not
taken, never block a cell for them, and SHALL report how many it dropped
in the next record; the host SHALL report a gap in sequence numbers.

#### Scenario: Host away
- **WHEN** the host stops reading while cells make 100,000 grants, then reads again
- **THEN** cells were never blocked, and the log holds a record of how many records were dropped
