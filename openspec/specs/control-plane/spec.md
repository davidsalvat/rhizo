# control-plane Specification

## Purpose

How the host drives a running kernel: a control kernel that keeps a table
of cells, the versioned protocol on its virtio socket device or serial
line, the `rhizo`
command-line tool (`up`, `run`, `ps`, `fork`, `suspend`, `resume`,
`attach`, `kill`, `down`, `chat`), standard input sent to cells, and the
interactive chat with an agent in a cell.

## Requirements

### Requirement: Control kernel
A `control` kernel build SHALL boot, say hello on its control channel, and
then serve the host's requests until asked to power off: run, list,
suspend, resume, fork, freeze and kill cells, stream a cell's output, write
a file into a running cell, save a suspended cell or a template as bytes
and load bytes as one, report memory and cells. It SHALL decide nothing by
itself, and every reply SHALL carry the time the kernel took, in
nanoseconds.

#### Scenario: Power off
- **WHEN** the host asks the kernel to power off
- **THEN** the kernel replies, and the VMM ends

### Requirement: Cells under control
A cell SHALL run from an executable and a file set the kernel holds, with
the arguments, environment and added files the request gives. It SHALL keep
its identifier across suspend and resume; killing a cell that ended SHALL
forget it.

#### Scenario: Files and environment
- **WHEN** the host runs `python` with an added file `/app/answer.py`, that path as its argument and a variable in its environment
- **THEN** the cell runs the file, sees the variable, and exits with 0

#### Scenario: Through every operation
- **WHEN** the host runs the idle cell, suspends it, resumes it, forks it into two, kills the three and lists the cells
- **THEN** each request succeeds, the list shows the suspended cell while suspended and the three as killed after, and every reply carries a time

#### Scenario: Output and exit
- **WHEN** the host runs `hello` and streams its output
- **THEN** it receives what the cell printed, then that the cell exited with 0

#### Scenario: Refusals
- **WHEN** a request names a cell that does not exist, or an executable the kernel does not hold, or asks to resume a running cell
- **THEN** the kernel refuses it with the reason and its time, and keeps serving

### Requirement: Control channel on every VMM
The control channel SHALL be the VM's virtio socket device where the VM
has one, and the VM's serial line otherwise, on QEMU, Firecracker and
Cloud Hypervisor and on both architectures. The kernel's console text
SHALL stay on the serial line, and a cell's output SHALL reach the host
only in the protocol's frames.

#### Scenario: Boot on the default VMM
- **WHEN** `rhizo up` boots the control kernel on QEMU (`microvm` on x86_64, `virt` on AArch64)
- **THEN** the host receives the kernel's hello on the VMM's standard output, after its console text

#### Scenario: Without a socket device
- **WHEN** the control kernel runs on QEMU and the host's `/dev/vhost-vsock` is missing or unusable
- **THEN** requests and replies take the serial line, and the `control` test step passes as before

### Requirement: Control protocol
Frames SHALL start with the byte 0x01 and `Z`, then a version, a kind, a
request identifier and a payload length (little endian), then the payload;
replies and output SHALL carry the identifier of the request they answer.
Decoding SHALL never panic and never allocate more than the bytes received:
a frame of another version SHALL be refused and skipped, a payload over
1 MiB refused, a malformed payload refused, and the next frame found after
any text or damage that leaves its header readable.

#### Scenario: Round trip
- **WHEN** any request or message is encoded, with any identifier, between any console text
- **THEN** decoding gives back the same text, and the same requests or messages with their identifiers

#### Scenario: Hostile input
- **WHEN** arbitrary bytes, or a valid frame with one byte changed, are decoded
- **THEN** nothing panics, and a valid frame after them is found

### Requirement: The rhizo tool
`rhizo` SHALL boot a VM with the control kernel (`up`, choosing the VMM,
architecture, memory, CPUs and acceleration), keep a state that later
commands use to reach it, and offer `run` (templates: `python-agent`,
`python`, any program the kernel holds), `ps`, `stats`, `fork`, `suspend`,
`resume`, `freeze`, `save`, `load`, `attach`, `kill` and `down`, each
printing the kernel's time and the round trip the host measured. Several
commands SHALL be able to talk to the same VM at once.

#### Scenario: Argument errors
- **WHEN** a command is unknown, misses its cell, or `run python-agent` misses `--llm` or `--model`
- **THEN** `rhizo` fails with a message and talks to no VM

#### Scenario: Up and down
- **WHEN** `rhizo up` then `rhizo down` run
- **THEN** the first returns once the kernel answers, and the second once the VM and its state are gone

### Requirement: The agent through the control plane
`rhizo run python-agent --llm URL --model NAME` SHALL run the CPython agent
against that model (a loopback address rewritten to the host as the guest
sees it), suspend and resume it after every turn, fork it into three
branches at its decision point with each branch's number in `/branch`, end
the agent, print each step with the model's time apart from Rhizo's, and
end with `rhizo-demo done` when every branch exited with 0; it SHALL fail
otherwise.

#### Scenario: Transcript against the fake model
- **WHEN** the `control` test step runs the agent with `--transcript` against the host's fake model
- **THEN** its lines equal the recorded transcript, with one suspend per turn and one fork

### Requirement: Demo wrapper
`cargo xtask demo agent` SHALL build the control kernel and `rhizo` and run
the agent through `rhizo up`, `rhizo run python-agent` and `rhizo down`.

#### Scenario: Result of the demo
- **WHEN** `rhizo run python-agent` fails or succeeds
- **THEN** `cargo xtask demo agent` fails or succeeds with it, and the VM is down either way

### Requirement: Standard input from the host
A cell the host starts with input SHALL read, on descriptor 0, a pipe of
64 KiB whose only write end the host holds, outside the cell's
descriptors. A cell started without input SHALL read end of file on
descriptor 0, as before.

#### Scenario: Descriptor 0 of a chat cell
- **WHEN** the host starts the chat agent with input
- **THEN** the agent blocks reading its standard input until the host writes to it

### Requirement: Input requests
`input` SHALL write bytes into a running cell's standard input whole or
not at all, and `close-input` SHALL close the host's end so that the cell
reads end of file once the rest is read; a thread blocked reading or
polling descriptor 0 SHALL wake. Input SHALL be refused for a cell that is
not running, has no input from the host, or closed it on either side, and
when its unread input leaves too little room.

#### Scenario: A blocked reader wakes
- **WHEN** a cell started with input blocks reading descriptor 0 and the host sends a line with `input`
- **THEN** the cell reads that line and goes on

#### Scenario: End of input
- **WHEN** the host sends `close-input` to such a cell
- **THEN** it reads what was left, then end of file, and further input is refused

### Requirement: Input across suspend and fork
A suspended cell SHALL keep its unread input and its open host end across
resume. Each branch of a fork, and each cell spawned from a template,
SHALL get its own copy of the input, holding the bytes unread at that
moment and written only when the host addresses that cell.

#### Scenario: Branches have their own input
- **WHEN** a cell with unread input is forked into two and the host writes a line into the first child only
- **THEN** both children read the unread bytes, and only the first reads the line

#### Scenario: Input across suspend
- **WHEN** a cell with unread input is suspended and resumed
- **THEN** it reads the unread bytes, and the host's next input reaches it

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

### Requirement: Prompt output
A watched cell's output SHALL reach the host as soon as the cell waits with
output not yet sent, and at least every 10 ms while it runs.

#### Scenario: Answer then wait
- **WHEN** a watched cell prints a line and then blocks reading its input
- **THEN** the host receives the line without waiting for the 10 ms period

### Requirement: Chat
`rhizo chat --llm URL --model NAME` SHALL start the chat agent in a new
cell with input from the host, and `rhizo chat N` SHALL talk to cell `N`
again, resuming it if suspended. Each line typed SHALL go to the current
branch's input, and its answer SHALL be shown as it arrives, then the
turn's time split into the model's and Rhizo's. The end of the typed input
SHALL close the agent's input. With input that is not a terminal, each
line SHALL be echoed instead of a prompt.

#### Scenario: A conversation with branches, suspended and resumed
- **WHEN** the `control` test step types into `rhizo chat` against the fake model two messages, `/fork 2`, `/branches`, `/switch` to a branch, a message and `/suspend`, then runs `rhizo chat` on that branch, types a message, then two messages at once, and closes its input
- **THEN** `/branches` lists three running cells, `rhizo chat N` says it resumed the branch, every turn prints its model and Rhizo times, the agent exits with 0, and the conversation equals the recorded transcript on x86_64 and AArch64

### Requirement: Chat commands
A chat SHALL offer `/fork K` (fork the current branch into K and stay on
it), `/branches` (the session's branches with their cells and states),
`/switch N` (talk to cell N, resuming it if suspended), `/suspend`
(suspend the current branch and leave), `/exit` (end it and leave) and
`/help`.

#### Scenario: Chat argument errors
- **WHEN** `rhizo chat` has neither a cell nor both `--llm` and `--model`, or a typed command is unknown or malformed
- **THEN** `rhizo` refuses it with a message, and in a chat the conversation goes on

### Requirement: Sequential cell identifiers
The control kernel SHALL give the cells the host starts, forks or loads
identifiers from 1, each one more than the last given; suspending,
resuming and freezing a cell SHALL take none.

#### Scenario: Fork after a resume
- **WHEN** the host suspends cell `N`, resumes it and forks it into two, with no other cell started in between
- **THEN** the children are `N+1` and `N+2`

### Requirement: Kernel build reused
Building a kernel again with nothing changed SHALL compile nothing, whether
or not the optional cells (MicroPython, CPython) are built, so that an
unchanged `rhizo up` boots the kernel it built before.

#### Scenario: Second build
- **WHEN** the `control` test step builds the control kernel again, unchanged
- **THEN** cargo reports the kernel fresh

### Requirement: State after down
After `rhizo down` the state directory SHALL hold only `console.log`, the
last VM's console, and `audit/`, the audit log, which outlives every VM;
`rhizo up` SHALL first remove what an earlier server left there but those
two.

#### Scenario: Down
- **WHEN** the `control` test step runs `rhizo down`
- **THEN** the state directory holds only `console.log` and `audit`

### Requirement: Lines typed during a turn
A line typed while `rhizo chat` works on another SHALL wait for it to end,
and the chat SHALL say at once that it is queued. A prompt SHALL be shown
once per line, never in front of a line already typed.

#### Scenario: Two lines typed at once
- **WHEN** two messages are typed at once into `rhizo chat`
- **THEN** it prints `[rhizo] queued for the next turn` once, answers the first message, then the second

### Requirement: Templates under control
`freeze` SHALL make a running cell a template: it never runs again, `list`
shows it as a template, `fork` of it SHALL make cells from it (all or
none, each keeping no time of the template's waits), and `kill` SHALL drop
it; its memory goes back once no cell made from it shares it.

#### Scenario: Freeze and fork
- **WHEN** the host freezes the chat agent waiting for its input and later forks the template into two
- **THEN** `rhizo ps` lists it as a template, and each new cell answers its own input

### Requirement: Save
`save` SHALL send the exported snapshot of a suspended cell or a template
over TCP to the host address and port it names, through the network card,
first sending the request's one-time token, which the host checks before
it keeps a byte, then reply with its size, leaving the cell as it was. `rhizo save <id>
<file>` SHALL write the file once all its bytes came, and print its size,
the kernel's time, the round trip and the rate.

#### Scenario: Only the guest's connection
- **WHEN** another connection reaches the host's end of a save or a load first, with a wrong token
- **THEN** it is closed without a byte sent to it or kept from it, and the transfer completes with the connection that sends the request's token

#### Scenario: Save a template
- **WHEN** the `control` test step saves a template
- **THEN** `rhizo save` reports the file, its size and its rate, and refuses a cell that does not exist

### Requirement: Load
`load` SHALL fetch a snapshot of the size it names over TCP from the host
address and port it names, refused when memory cannot hold it, validate it
and make it a suspended cell or a template, or refuse it with the reason
and keep nothing. A VM without a network card SHALL refuse both, saying
so. `rhizo load <file> [--template]` SHALL send a file and print as
`save`.

#### Scenario: A template and a suspended cell across a reboot
- **WHEN** the `control` test step freezes a chat agent into a template after one turn, leaves another suspended after one turn, saves both, runs `rhizo down` and `rhizo up`, loads the first as a template and forks it into two, and loads the second and talks to it
- **THEN** each of the two copies and the resumed cell answers its next message right

#### Scenario: Refused files
- **WHEN** `rhizo load` is given a saved file with one byte changed, its first half only, or the architecture of the other in its header
- **THEN** it fails, saying `checksum mismatch` for the first two and `taken on` the other architecture for the third

### Requirement: Control over vsock
A control kernel SHALL say hello on its serial line once booted, listen on
vsock port 1024 of its socket device, and say hello again on each
connection the host makes there. From the first on, its frames SHALL take
that connection only: between two, audit records and the output of cells
SHALL wait. A connection that replaces another between two looks of the
kernel SHALL be greeted in the same way, and no byte of one connection
SHALL be read as part of another's frames.

#### Scenario: Second hello
- **WHEN** the host connects to port 1024 of a booted control kernel's socket device
- **THEN** it receives a hello on the connection, and its requests sent there are answered there

#### Scenario: A reconnect between two looks
- **WHEN** the host resets its connection in the middle of a frame and connects again, and the kernel receives the reset, the new connection and its first bytes together
- **THEN** the new connection has a new number, the old connection's partial frame is dropped, and the new connection's bytes are read only as its own

### Requirement: Socket device on every VMM
The host SHALL give a control kernel's VM a socket device on Firecracker
and Cloud Hypervisor, and on QEMU when the host's `/dev/vhost-vsock` is
usable, and drive the kernel through it.

#### Scenario: Cloud Hypervisor
- **WHEN** the `control` test step runs on Cloud Hypervisor, whose serial line takes no input from a pipe
- **THEN** the kernel answers every request, over its socket device

### Requirement: One vsock connection
The control kernel's vsock stream SHALL hold one connection at a time,
made by a request to its port, and answer any other packet with a reset,
except a reset; it SHALL reset its connection when the peer sends a
shutdown, another socket type, or a length that is not its payload's, and
ignore unknown operations.

#### Scenario: Hostile packets
- **WHEN** arbitrary packets (any addresses, lengths, credit values and operations) reach the stream between its writes and reads
- **THEN** nothing panics, and every packet it sends carries a payload of its stated length

### Requirement: Bounded vsock buffers
The vsock stream SHALL never send more than the credit its peer gave, never
hold more unread bytes than the receive buffer it advertises (256 KiB),
and reset its connection when the peer sends beyond its credit or reads
too little to take 4 MiB of pending output. Nothing a device sends SHALL
make the driver read or write outside its buffers.

#### Scenario: Credit overflow
- **WHEN** the peer gives any credit, counters that overflow included, while the stream has bytes to send
- **THEN** the stream sends at most the peer's buffer less what it sent and the peer has not read

#### Scenario: Hostile device
- **WHEN** the device reports a used buffer shorter than a header, a length beyond the buffer, or a descriptor out of range
- **THEN** the driver skips or clips it and its buffers keep working

### Requirement: Control channel secret
A control kernel with a socket device SHALL draw a 256-bit secret at boot
from its generator seeded from the hardware, and give it only on its
serial line, before its hello, as the console line `vsock: secret `
followed by 64 hex digits; never on its command line. Without a hardware
random source it SHALL not listen on vsock, and its frames SHALL stay on
the serial line.

#### Scenario: Secret before the hello
- **WHEN** a control kernel with a socket device boots on a CPU with a hardware random source
- **THEN** its serial line carries the secret line, then the hello

### Requirement: Authenticated vsock connections
The control kernel SHALL serve a vsock connection only once its first 32
bytes are the secret, compared in constant time once all 32 have come.
Before that it SHALL neither read nor answer the connection's bytes, nor
send it any frame. Every new connection, after a drop too, SHALL present
the secret again.

#### Scenario: A stranger's request
- **WHEN** a connection to port 1024 sends frames, or a wrong secret followed by a power-off request, as its first bytes
- **THEN** it is reset without receiving a byte, the kernel does not power off, and the host's connection that presents the secret is then greeted and answered

#### Scenario: A split secret
- **WHEN** a connection sends the secret split over many packets, followed by a frame
- **THEN** it is served, and the frame is read as its first

#### Scenario: A reconnect after a drop
- **WHEN** the host's served connection ends and a new connection is made
- **THEN** the new connection is not served until it presents the secret

### Requirement: Refused vsock connections
The control kernel SHALL reset a connection whose first 32 bytes are not
the secret, that has not sent them within 2 seconds, or that has not sent
them when another peer asks to connect; it SHALL then keep listening, and
count and report each refusal on its console.

#### Scenario: A slow connection
- **WHEN** a connection sends part of the secret and nothing more for 2 seconds
- **THEN** it is reset, the refusal is reported, and a later connection with the secret is served

#### Scenario: A stranger connected first
- **WHEN** a stranger's connection holds the stream without the secret and the host connects
- **THEN** the stranger's connection is reset and the host's is served once it presents the secret

### Requirement: The host presents the secret
The host's tools (`xtask` and `rhizo up`) SHALL read the control kernel's
secret from its serial line, keep it out of the console text they show or
store, persist it nowhere, and send it as the first bytes of every vsock
connection to the kernel, on every VMM; with no secret given they SHALL
drive the kernel over its serial line. `rhizo up` SHALL keep its state
directory at mode `0700` and its control socket at mode `0600`.

#### Scenario: Console log
- **WHEN** `rhizo up` boots a control kernel with a socket device
- **THEN** its `console.log` holds no secret line, its state directory has mode `0700`, and its requests are answered over the vsock connection

### Requirement: Protocol versions on both sides
The kernel's hello SHALL name its protocol version. `rhizo` SHALL speak
the current version and the one before it, and SHALL refuse a kernel of
any other version with a message naming both versions and how to
upgrade (save the cells, `rhizo down`, `rhizo up` with the new kernel,
`rhizo snapshot upgrade`, load). `rhizo down` SHALL end a VM whose kernel
speaks any version.

#### Scenario: Old kernel
- **WHEN** `rhizo` meets a kernel two protocol versions older
- **THEN** it talks to no cell and prints both versions and the upgrade steps, and `rhizo down` ends that VM

### Requirement: The deny floor from `rhizo up`
`rhizo up` SHALL send the kernel its deny floor (`floor`, protocol version
4) after the hello and before any cell starts: the `--deny CIDR` rules and
the IPv4 addresses of the host's interfaces, and carved out of the floor
the `--model HOST:PORT` endpoint and each `--allow-host-port PORT`, as
exact TCP endpoints, and each `--allow PROTO:CIDR:PORTS`, an endpoint or a
range, at most 64 of each. The kernel SHALL refuse it from a scoped client and
SHALL audit every floor it is given.

#### Scenario: Host service and model endpoint
- **WHEN** the `control` test step runs `rhizo up --model` and a cell with egress `any:0.0.0.0/0:0-65535` connects to another service on the host and to the model endpoint
- **THEN** the first fails with `EACCES`, the second connects, and `rhizo audit tail` shows the refusal as `egress-denied`

#### Scenario: The host's other addresses
- **WHEN** `rhizo up` runs on a host with an interface at 198.51.100.7
- **THEN** the floor it sends denies 198.51.100.7, and the audit record of the floor shows it

#### Scenario: A floor longer than a record
- **WHEN** the rules of a floor do not fit one audit record
- **THEN** the records that follow hold the rest, and every rule is whole in one of them, those carved out first

#### Scenario: More addresses than the floor holds
- **WHEN** the host's interfaces have over 64 addresses that no `--deny` range holds
- **THEN** `rhizo up` fails and says so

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
The host SHALL be able to re-parent a cell or make it a root, a root with
an exclusive CPU set (`--cpus`, protocol 5), narrow or set its egress and
limits, kill, suspend or resume a whole subtree, and grant, list and
revoke handles (`rhizo reparent`, `policy`, `grant`, `grants`, `revoke`,
and `--tree` on `kill`, `suspend` and `resume`).

#### Scenario: Grant and revoke from the host
- **WHEN** the host grants a channel between two cells, they exchange a message, and the host revokes it
- **THEN** the message arrives, and after the revocation both ends read end of file

#### Scenario: A child made a root with CPUs of its own
- **WHEN** `rhizo reparent N --to root --cpus 2-3` makes a cell with a child of its own a root on a VM with 4 CPUs
- **THEN** both run only on CPUs 2 and 3 from then on, and a set for a move under a cell, or one holding CPU 0, is refused with the cell left where it was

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
that moves a cell out of it, or that widens a policy or a limit. A cell
loaded suspended under a parent in the subtree SHALL count as inside it
before it resumes, and still after a resume whose placement is refused,
which SHALL NOT leave it running outside that parent.

#### Scenario: Out of scope
- **WHEN** a client of a socket scoped to cell 3 kills cell 3's child, then asks to kill cell 9 of another domain
- **THEN** the first succeeds and the second is refused, and cell 9 runs on

#### Scenario: A loaded cell before it resumes
- **WHEN** a client of a socket scoped to cell 3 with `--save` loads a suspended cell under cell 3
- **THEN** it can list, save, resume and kill it, and a client of a socket scoped to another cell is refused each

#### Scenario: A loaded cell whose placement is refused
- **WHEN** a client of a socket scoped to cell 3 loads a cell under cell 3 with more memory than cell 3 may give, and resumes it
- **THEN** the resume is refused, and the same client still lists the cell, suspended, and kills it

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

### Requirement: Module commands
`rhizo` SHALL offer `module load` (verify and load a signed module),
`module list`, `module build [--twice]` (start a builder for a lockfile),
`module review`, `module approve` (sign with the operator's key and add it
to the catalogue), `module request` (show lockfiles agents asked for) and
`run --modules FILE` (a cell's module policy).

#### Scenario: Build to catalogue
- **WHEN** the operator builds a module from a lockfile, reviews it and approves it
- **THEN** a signed file appears in the catalogue, `module load` accepts it, and the builder's domain is gone

### Requirement: Approvals from the host
The kernel SHALL send the host an event for each module request whose
approver is the host (an `approval-asked` audit record, protocol 5), and
`rhizo approvals`, `rhizo approve ID` and `rhizo deny ID` SHALL list and
answer them. Every answer, and every waiting request refused at its
deadline or cancelled, SHALL be an audit record saying who answered.

#### Scenario: Operator approves
- **WHEN** an agent asks for an `ask` module and the operator runs `rhizo approve` on its request
- **THEN** the agent receives the module's channel

#### Scenario: Nothing waiting
- **WHEN** the operator runs `rhizo approve 7` or `rhizo deny 7` and no request waits as number 7
- **THEN** it is refused, saying so, and `rhizo approvals` lists nothing

### Requirement: Key and proxy commands
`rhizo` SHALL offer `keys generate --purpose modules|revocation`, `keys
rotate`, `keys revoke`, `module resign`, `module check` (loaded or
catalogue modules that are revoked or about to expire), `module unload
[--kill]` and `proxy` (the package proxy, also started by `module build`).

#### Scenario: Revoking a loaded module
- **WHEN** the operator revokes the digest of a module loaded in a running VM and runs `rhizo module check`, then `rhizo module unload --kill`
- **THEN** the check names the module, no new add of it succeeds, and its running copies end

### Requirement: CPU profile at run
`rhizo run --cpu-profile host|baseline` SHALL start the cell with that
CPU profile (default `host`), carried as an optional trailing field of
`run` that takes a byte only when the profile is not `host`. A profile
the kernel cannot keep SHALL be refused with the reason, and no cell
made.

#### Scenario: Run with the baseline profile
- **WHEN** `rhizo run --cpu-profile baseline hello` runs on a host that can keep it
- **THEN** the cell runs with the `baseline` profile and prints as without it

#### Scenario: Older protocol
- **WHEN** a `run` with the `host` profile and one with the `baseline` profile are encoded
- **THEN** the first has the bytes a `run` had before the field existed, and the second one byte more

### Requirement: CPU profile refusals at resume and load
`resume` and `load` of a snapshot whose CPU profile the host cannot keep
SHALL be refused with the profile and the missing features, using the
existing `Failed` and `BadSnapshot` errors with their message.

#### Scenario: Load refused
- **WHEN** `rhizo load` is given a file whose recorded CPU features this host lacks
- **THEN** it fails, saying `cpu profile` with the profile name and the features missing

### Requirement: Scoped transfers
A scoped client SHALL NOT choose where the kernel connects. `rhizo scope`
SHALL open the listener of each `save` and `load` itself, put its own
address and token in the request, and copy the bytes between it and a file
descriptor the client passes with the request; a transfer request without
one SHALL be refused. The audit record of a scoped transfer SHALL name the
address and port, never the token.

#### Scenario: A client names an address
- **WHEN** a scoped client saves a cell of its subtree, naming a listener of its own, and passes a descriptor
- **THEN** the listener gets no connection, the descriptor holds the file, and the audit record names the relay's address and port

#### Scenario: No descriptor
- **WHEN** a scoped client asks for a `save` and passes no descriptor
- **THEN** it is refused with the reason, and the kernel gets no request

### Requirement: Scoped transfers end
A scoped transfer SHALL end, and its listener, its thread and the client's
descriptor with it, when the kernel's connection closes, when the kernel
replies, and when the client disconnects, whatever the client's descriptor
does. A `load` whose descriptor ends before the announced size SHALL fail
with an error that says so. One `rhizo scope` SHALL run at most 4
transfers at once and refuse more.

#### Scenario: A pipe that never gives a byte
- **WHEN** a scoped client loads from a pipe nobody writes to, then disconnects
- **THEN** the transfer ends, and `rhizo scope` holds no thread or descriptor more than before it

#### Scenario: A short file
- **WHEN** a scoped client announces a load of 1 MiB and its descriptor ends after 1,000 bytes
- **THEN** the load is refused, saying how many bytes came of how many

### Requirement: Minimum transfer rate
The kernel SHALL end a `save` or a `load` that moves less than 1 MiB in
10 s before its last byte, and reply that it stalled.

#### Scenario: One byte at a time
- **WHEN** the host's end of a `load` sends one byte every 9 s
- **THEN** the load is refused within 20 s and the next request is served

### Requirement: Promotion under a scope
The kernel SHALL count as moved out of the subtree, and refuse to a scoped
client, a new cell that would be promoted when its parent ends. A cell to
which the operator or another cell gave that policy SHALL still be promoted
when a scoped client ends its parent.

#### Scenario: A cell that would leave at its parent's end
- **WHEN** a client scoped to cell 3 asks for a cell under cell 3 with the policy `promote`, by `run`, `load` or `fork`, or forks a running cell that has it
- **THEN** each is refused as denied, and no cell is made

#### Scenario: The operator's promotion
- **WHEN** the operator starts a cell with the policy `promote` in cell 3's subtree, and a client scoped to cell 3 ends its parent
- **THEN** the cell runs on as a root

### Requirement: Cells that wait for a parent
The kernel SHALL refuse a `load` of a suspended cell under a parent, before
any byte moves and with the figure passed, when the parent may have no
children, when the cells waiting for it would be, with the new one, more
than the children it may still have, or when their snapshots would together
be larger than the memory it has free. What waits in the whole subtree of
each ancestor with limits SHALL fit that ancestor's own limits too. A load
being received SHALL count as waiting.

#### Scenario: More cells than the parent may have
- **WHEN** a scoped client loads idle cells under a parent with room for 2 more, and resumes none
- **THEN** the third load is refused saying so, and after one of the two is killed another load succeeds

#### Scenario: More memory than the parent has
- **WHEN** a client loads under a parent a snapshot larger than the memory the parent has free
- **THEN** the load is refused with both sizes, and the host's end of the transfer gets no connection

#### Scenario: Load, start a child, load under the child
- **WHEN** snapshots that fill a cell's memory limit wait for it, a child is then started under it with room of its own, and a snapshot is loaded under that child
- **THEN** the load is refused with the ancestor's figure

### Requirement: Rows of ended cells
The control kernel SHALL keep the rows of at most 1,024 ended cells and
4 MiB of their output. Past either, the domain with the most of it SHALL
forget its cell that ended first, only after that cell's watchers got its
last output and its end, and the host its audit record. A promoted cell
SHALL count for the domain it came from.

#### Scenario: Run and kill for ever
- **WHEN** a client runs and kills an idle cell 1,100 times
- **THEN** the list holds 1,024 ended cells, and the audit log has 1,100 ends

#### Scenario: A quiet neighbour
- **WHEN** a cell of one domain prints and ends, and a client in another domain then runs and kills 1,100 cells, some of them promoted to roots first
- **THEN** the first cell is still listed with its exit status, and its output is still read

### Requirement: Waiting cells and changes of their parent
Cells already waiting for a parent SHALL stay when its room shrinks, their
resume refused if they no longer fit, and SHALL be ended when it ends, also
when its own parent's end ended it.

#### Scenario: A parent narrowed
- **WHEN** a cell waits for a parent whose limits are then lowered below what the cell asks for
- **THEN** the cell is still listed, its resume is refused, and it still waits

#### Scenario: A parent that ends
- **WHEN** a cell waits for a parent, and the parent of that parent is killed
- **THEN** `ps` shows the waiting cell killed, and the audit log has its end

### Requirement: Watches end with their client
A watch (an `output` request, or `run` and `fork` with `watch`) SHALL
end when the client that made it is gone (a read of its connection
gives 0 bytes or an error, its write side shut down included, or a write
to it fails): the server of `rhizo up` SHALL send the kernel an
`unwatch` naming it and its cells, unscoped, and the kernel SHALL stop
sending output to it. Only the server SHALL send `unwatch`, refusing
one from a client, and the kernel SHALL refuse a scoped one.

#### Scenario: A scoped watch ends with its client
- **WHEN** a scoped client's `attach` ends after the scope's root has ended or the cell has left the subtree
- **THEN** its watch ends all the same

#### Scenario: One copy per watch
- **WHEN** the host attaches to a running cell and ends the `attach` ten times, then attaches again and the cell prints
- **THEN** the kernel sends the cell's output once

### Requirement: Output kept between watches
Output the kernel sent to a watch whose client had gone, before its
`unwatch` took effect and while no live watcher of the cell had it,
SHALL go once to the next accepted `output` request on that cell, after
its reply and before the kernel's kept output. Output written to a
client before it went is that client's. The server SHALL hold at most
1 MiB per cell and 16 MiB in all, and drop a forgotten cell's. A cell
with no watcher SHALL keep its newest 1 MiB of output for the next one.

#### Scenario: Output while nobody watches
- **WHEN** an `attach` to a cell ends, then the cell prints a line and ends, then the host attaches again
- **THEN** the second `attach` shows the line, then the cell's end

#### Scenario: Two closed watches
- **WHEN** two `attach`es to a cell end, then the cell prints a line, then the host attaches again
- **THEN** the third `attach` shows the line once

#### Scenario: A live watcher saw it
- **WHEN** one `attach` to a cell is open and another has ended, the cell prints a line, then the open one ends and the host attaches again
- **THEN** the last `attach` does not show the line

#### Scenario: Output not written to a client that went
- **WHEN** the server cannot write a line of a cell's output to an `attach` that has just ended, and no other `attach` of the cell is open
- **THEN** the next `attach` shows the line, once

#### Scenario: Output right after a detach
- **WHEN** an `attach` ends and the next command, on another connection, makes the cell print at once
- **THEN** the next `attach` shows the line, once

### Requirement: Watchers per cell
The kernel SHALL refuse, with the reason, a scoped `output` request on
a cell that has 8 watchers or more, and an unscoped one on a cell that
has 16 or more.

#### Scenario: Too many watchers
- **WHEN** a cell already has 16 watchers and another `output` request names it
- **THEN** the kernel refuses it with the reason and keeps the other watches

#### Scenario: A scoped client cannot lock the operator out
- **WHEN** a scoped client has 8 watches open on a cell and asks for a 9th
- **THEN** the kernel refuses it, and the operator's `attach` to the cell is accepted

### Requirement: Lists in parts
`list`, `grants` and `approvals` SHALL be answerable in parts: the rows
numbered from a given one on, in rising order, at most 64 KiB of them, with
how far the listing goes. Whatever the number of cells and what they hold,
the host SHALL be able to list all of them. Over one listing a cell SHALL
appear at most once, and one that is there from the first part to the last
SHALL appear. A listing SHALL end even if cells keep starting.

#### Scenario: More cells than one frame holds
- **WHEN** a kernel holds cells whose rows together pass 1 MiB, and the operator runs `rhizo ps`
- **THEN** it shows each of them once

#### Scenario: Cells come and go between parts
- **WHEN** a cell ends and another starts between two parts of a list
- **THEN** every cell that lived through the listing is shown once, and neither of the two is shown twice

#### Scenario: A scoped list
- **WHEN** a client scoped to a cell lists in parts
- **THEN** it gets the cells of that subtree only, in every part

#### Scenario: A kernel of the version before
- **WHEN** the host lists the cells of a kernel that does not know parts
- **THEN** it asks for the whole list, as before

### Requirement: Lists when memory is short
When memory is short, the parts of a list SHALL be smaller. A part SHALL be
refused only when memory cannot hold one row, and the kernel keeps running.
Module children that memory has no room to enter in the kernel's table SHALL
be counted in the list, and `rhizo ps` SHALL print that count.

#### Scenario: Little memory left
- **WHEN** cells have taken nearly all memory and the operator runs `rhizo ps`
- **THEN** it shows every cell, in more parts, and the kernel keeps running

#### Scenario: Module children without room
- **WHEN** agents have started three module children since the last request, memory has no room to enter them, and the operator runs `rhizo ps`
- **THEN** it lists the other cells, and says on standard error that 3 module children are not listed because the kernel is short of memory

### Requirement: The tree shows every cell
`rhizo ps --tree` SHALL print every cell the listing gave exactly once,
also when a cell moved, or its parent ended, while the list was read.

#### Scenario: Two cells swap places
- **WHEN** the list was read while a parent and its child changed places, so that each names the other as its parent
- **THEN** both are printed, once each

### Requirement: Clients do not wait for each other
The background server SHALL NOT wait for a client to read. It SHALL keep
16 MiB that a client has not read. Past that, new output of cells SHALL be
lost for that client only, which is told how many bytes. It closes the
connection of a client that leaves 32 MiB of replies unread. Every request
SHALL get a reply or an error while its connection is open.

#### Scenario: A client stops reading
- **WHEN** a client watches a cell that prints without end and stops reading
- **THEN** other clients get their replies, and the audit log its records, as before

#### Scenario: A slow client reads on
- **WHEN** that client reads again, over 16 MiB behind
- **THEN** it gets the output up to 16 MiB, how many bytes were lost after it, and then the cell's end

#### Scenario: An unreadable reply
- **WHEN** the server cannot read the kernel's reply to a request
- **THEN** the client that sent the request gets an error

### Requirement: Received transfers are bounded
The host SHALL refuse a transfer from the kernel that brings more bytes than
the VM has memory, that sends nothing for a minute, or that takes longer in
all than a minute and 10 s for each MiB it brought.

#### Scenario: Endless transfer
- **WHEN** the VM's end of a save sends without end, stops without
  closing, or sends a byte now and then
- **THEN** the command fails, and holds no more than the VM's memory

### Requirement: Saved and loaded files in the audit log
`rhizo save` and `rhizo load` SHALL append a record to the audit log, chained
as the others, with the cells saved or made, the file's path and its
BLAKE2b-512. `rhizo save` SHALL write nothing of the file before its record
is in the log. Both records SHALL name the CRC-32C of the bytes that crossed.

#### Scenario: A file saved and loaded
- **WHEN** a cell is saved as a diff, and the file is copied elsewhere and loaded
- **THEN** `rhizo audit tail` shows a `saved` and a `loaded` record with the same digest, each naming its cell and its file

#### Scenario: A diff
- **WHEN** a cell is saved as a diff, which `rhizo` completes with its base's digest
- **THEN** the kernel's record and `rhizo`'s name the same CRC-32C, that of the bytes that crossed

### Requirement: Refused requests of cells are audited
A request on a cell's kernel endpoint refused with `EACCES` SHALL be an audit
record naming the cell and the request.

#### Scenario: Probing for rights
- **WHEN** a cell whose kernel endpoint has the derive right only asks for a channel and for a child
- **THEN** both fail with `EACCES`, and the log holds a `tree-denied` record of the cell for each

### Requirement: Cells leave room in the audit ring
Records of what cells cause, denials or not, SHALL take the kernel's 64 KiB of
audit records only up to half, so that cells cannot displace records of what the
host does. Each that finds no room SHALL be counted as one dropped record.

#### Scenario: Cells flood the ring
- **WHEN** hundreds of cells are denied without end while the host takes no records, and the host then sets a policy
- **THEN** the policy's record is in the ring, with the number of records dropped before it

#### Scenario: Adds asked without end
- **WHEN** a parent refuses its child's adds over and over while the host takes no records, and the operator then answers another add
- **THEN** that add was in the operator's list, and the operator's answer is in the ring

### Requirement: Files that hold a cell's memory
Every file `rhizo` writes that holds a cell's memory (`save`, `snapshot
upgrade`, `module build`, `module approve`) SHALL be readable and writable
by its owner alone, whatever was there before and whatever the umask gives.
Its bytes SHALL be written to a new file no other write shares, and take the
name asked for only once whole. No link SHALL be followed, a target that is
no regular file SHALL be refused, and a write that fails SHALL leave nothing.

#### Scenario: Saves at once
- **WHEN** two cells are saved at once to names that differ only in their extension
- **THEN** each file holds its own cell

#### Scenario: A file others could read
- **WHEN** a cell is saved over a file with mode `0644`
- **THEN** the file holds the cell, with mode `0600`

#### Scenario: A link at the target
- **WHEN** a cell is saved to a name that is a link to another file
- **THEN** the other file stays as it was, and the name is a new regular file

### Requirement: Cell output on a terminal
When its standard output is a terminal, `rhizo` SHALL show a cell's output
with every control character but line breaks and tabs, and every character
that reorders text or cannot be seen, written out, however the output is cut
in pieces.

#### Scenario: A cell that drives the terminal
- **WHEN** a cell prints an escape that moves the cursor, then `[rhizo] cell 7 exited 0`, and `rhizo attach` shows it on a terminal
- **THEN** the escape is written out as `\u{1b}`

#### Scenario: Output cut in pieces
- **WHEN** a character or a line's end comes in two pieces
- **THEN** it shows as if it came in one

### Requirement: The words of rhizo beside a cell's output
On a terminal, `rhizo`'s own words beside a cell's output (`[rhizo]`,
`rhizo:`, the names of cells and branches, the prompt of `chat`) SHALL be in
reverse video, which no cell's output can have there.

#### Scenario: A cell that speaks as rhizo
- **WHEN** a cell prints `[rhizo] cell 7 exited 0` and goes on, and `rhizo attach` shows it on a terminal
- **THEN** the cell's line is not in reverse video, and the line `rhizo` prints at the cell's end is

### Requirement: Exact output without a terminal
When its standard output is no terminal, `rhizo run` and `rhizo attach` SHALL
write the bytes the cell printed as they are, and nothing in reverse video.

#### Scenario: Output read by a program
- **WHEN** the same output goes to a pipe
- **THEN** its reader gets every byte the cell printed

### Requirement: Refused forks say what they need
A fork refused because its children's memory limits do not fit SHALL say how
much memory they need, for all and for each, and how much is left. `rhizo
chat` SHALL add what makes room, and the conversation SHALL go on.

#### Scenario: More branches than the VM holds
- **WHEN** someone types `/fork 8` in a chat whose agent has a limit of 64 MiB, in a VM of 256 MiB
- **THEN** the chat says that 8 children need 512 MiB, how much is left, and to make fewer branches or start a larger VM, and the next message is answered

### Requirement: The broker's key

`rhizo up` SHALL make a new random key for the accelerator broker of each
VM, keep it in a file only its user can read, and give it to the kernel in
the request that registers the accelerator. The key SHALL NOT appear on a
command line, in an environment, in a log or in an error.

#### Scenario: Starting a VM with an accelerator

- **WHEN** a VM starts with `--accelerator fake`
- **THEN** its cells reach the model, the key's file has mode `0600`, and
  `rhizo down` removes it

#### Scenario: A key file others can read

- **WHEN** `rhizo accel serve` is given a key file its group or others can
  read
- **THEN** it does not start, and says why without the key

### Requirement: The code of an approval
`rhizo approvals` SHALL print, with all each request grants, a code that is a
digest of what it prints. `rhizo approve ID` SHALL show the request and ask
when its input and output are a terminal, and SHALL need that code when they
are not.

#### Scenario: Number used again in another VM
- **WHEN** a script runs `rhizo approve 1` with the code of an add of a VM that ended, and another add waits as number 1
- **THEN** it is refused, the add goes on waiting, and `rhizo approvals` lists it

#### Scenario: No code outside a terminal
- **WHEN** a script runs `rhizo approve 1` without a code
- **THEN** it is refused, saying that `rhizo approvals` prints it

### Requirement: Free memory for cells
The free memory the control kernel reports, and `rhizo stats` prints, SHALL
be what cells may still take: the free frames, less the kernel's reserve and
what is set aside for cells with a memory limit.

#### Scenario: Set aside for a cell
- **WHEN** a cell gets a memory limit larger than what it holds
- **THEN** the free memory falls by the difference at once, and not again as the cell takes memory within its limit

### Requirement: A model endpoint is opened for its cell
`rhizo` SHALL open the endpoint of `--egress model --llm` for the cell it is
given to, not for the VM.

#### Scenario: The floor is unchanged
- **WHEN** `rhizo run --egress model --llm URL` starts a cell
- **THEN** no `floor` audit record is written, and the cell's `policy` in `rhizo ps --tree` shows the opening

#### Scenario: A kernel of the version before
- **WHEN** `rhizo run --egress model --llm URL` starts a cell on a kernel of the previous protocol version
- **THEN** the endpoint is opened for that cell alone, as on a kernel of the current one

#### Scenario: A parent without the opening
- **WHEN** `rhizo run --parent N --egress model --llm URL` names a parent whose policy does not open the endpoint
- **THEN** it is refused, and no cell is made

### Requirement: The save right of a scope
Unless its scope was started with `--save`, the kernel SHALL refuse a scoped
client every request that sends a cell's memory or files to the host, and
audit the refusal. `rhizo scope` without `--save` SHALL refuse to start on a
kernel that cannot check this. The client SHALL still get what the cells of
its subtree print.

#### Scenario: A scope without the save right
- **WHEN** a client of a scope started without `--save` suspends a cell of its subtree and asks to save it, in each way, then freezes another into a template and asks to save that
- **THEN** each save is refused and audited as a scope denial, no byte leaves the kernel, and the client still resumes the cell and reads its output

#### Scenario: A scope on an older kernel
- **WHEN** `rhizo scope 3 --socket PATH` meets a kernel of the protocol version before the save right
- **THEN** it does not start, and says that the client could save

### Requirement: The kernel's record of a save
The kernel SHALL record each save before it connects to send it, whoever asked
for it: the kind of save, the cell, the size and CRC-32C of the bytes, their
destination and the client's scope. If the transfer fails, it SHALL record
that and how many bytes may have left. The record of a load's cells SHALL name
the size and CRC-32C of the bytes loaded.

#### Scenario: A save without `rhizo save`
- **WHEN** a client that speaks the control protocol itself saves a cell, through a scope with `--save`
- **THEN** the audit log has the kernel's record of it, with the size and CRC-32C of the bytes the client got and the scope's cell

#### Scenario: A save cut halfway
- **WHEN** the listener closes after some of the bytes of a save
- **THEN** the log has the save's record, then one that says it was cut and at most how many bytes left

### Requirement: No save goes unrecorded
If the record of a save cannot be kept or does not leave the VM within a
second, the kernel SHALL refuse the save and send none of it. Until a record
leaves again it SHALL wait 10 ms at most for each save. A record has left once
the host's side of the channel has taken it; the server that writes the log may
not have read it yet, and one that dies then loses it. `rhizo scope`
SHALL give its client no byte of a save whose record is not in the audit log.

#### Scenario: The host's disk is full
- **WHEN** a client of a scope with `--save` saves a cell and the host cannot append the kernel's record to the audit log
- **THEN** the client gets no byte, and the save fails because the audit log did not take the record

#### Scenario: Nobody reads the audit records
- **WHEN** the host stops reading the control channel, its queue is full, and a save is asked
- **THEN** the save is refused because the audit log is full and no byte of it leaves; once the host reads again the client gets the refusal, and the same save succeeds

#### Scenario: The host's server ends during a save
- **WHEN** the control connection ends while the kernel waits for a save's record to leave
- **THEN** the save is refused, no byte of it leaves, and the kernel answers the next connection

### Requirement: Cells cannot fill the way to the host
Over vsock, what cells cause SHALL never end the host's connection: past 2 MiB
waiting for the host, the output of cells SHALL wait with each cell, at most 2 MiB of it,
and past 2.5 MiB audit records SHALL wait in their 64 KiB. Watched cells SHALL
get equal parts of the room there is.

#### Scenario: Cells print without pause
- **WHEN** one or four watched cells print without pause for a second, over vsock, with the host's server running, slowed down or stopped for 2 seconds
- **THEN** each client gets its cell's end, and `list` is answered on the same connection

#### Scenario: A quiet cell beside loud ones
- **WHEN** another watched cell prints one line meanwhile
- **THEN** its client gets the reply to its `run`, the line and the cell's end

### Requirement: The server connects again
When its vsock connection to the kernel ends and the VM runs on, the server of
`rhizo up` SHALL connect again with the kernel's secret, and answer each
request in flight, a watch too, with an error. It SHALL never send a request
again by itself. The audit log SHALL then say after which record some may be
lost, and between which two some are.

#### Scenario: The audit log cannot be written for a while
- **WHEN** the server waits to write the audit log while replies to a client fill the kernel's queue until the kernel ends the connection, and the log can then be written
- **THEN** each of the client's requests gets one reply or error, `rhizo ps` answers, and the audit log has a `reconnected` record

#### Scenario: A request while there is no connection
- **WHEN** a client asks for something before the server is connected again
- **THEN** it gets an error at once that says nothing was done, and the same request on the same client connection is answered later

#### Scenario: Connections the kernel does not take
- **WHEN** the kernel ends new connections before its hello, then takes one
- **THEN** only that one counts as connected, and the audit log has one `reconnected` record

#### Scenario: Records lost with the connection
- **WHEN** the kernel's first record after a new connection is numbered 8, the last one logged is 2, and it says that 2 were dropped
- **THEN** the log has a `records-lost` record from 2 to 8 with a count of 3 before it, and `rhizo audit verify` reports 3 missing records

### Requirement: The server's queue is bounded
The server SHALL keep at most 16 messages read from the kernel and not yet
handled, and read no more until there is room. What handles them SHALL never
wait for the kernel to read.

#### Scenario: The kernel reads nothing for a while
- **WHEN** a client's request is stuck on its way to the kernel and a watch ends
- **THEN** replies and records the kernel sends are still handled

### Requirement: Lost output is said
Where the kernel did not keep some of a cell's output, those who watch the cell
SHALL get a line with the number of bytes lost, after the output they were
printed with or before the cell's end. A cell can print the same words: the
line is information for a person, and nothing SHALL rely on it.

#### Scenario: Over 1 MiB with nobody watching
- **WHEN** a cell prints over 1 MiB and ends, and the host then asks for its output
- **THEN** the host gets the first 1 MiB, the line `[rhizo: N bytes of output lost, as the kernel had no room for them]` with the number missing, and the cell's end

### Requirement: Diff save
`rhizo save --track <id> <file>` SHALL save as `rhizo save` does and
start tracking the cell's pages. `rhizo save --since <base> <id> <file>`
SHALL send `base`'s export id and write the kernel's diff naming `base`
by its BLAKE2b-512 digest; a refused base SHALL write no file and say to
save whole.

#### Scenario: Save, change, diff
- **WHEN** the `control` test step saves a suspended cell with `--track`, resumes it, makes it write, suspends it and saves it with `--since`
- **THEN** the diff is smaller than the first file and names it by digest

### Requirement: Diff load
`rhizo load` of a diff SHALL rebuild the whole file from the base files
in `--base` or the diff's directory, following a chain of diffs, using
a file as a base only once its digest is checked to be the one named,
and SHALL refuse, naming the digest, a diff whose base it cannot find
and a chain that names a base twice.

#### Scenario: Load a diff
- **WHEN** the cell saved as a diff is killed and the diff loaded
- **THEN** the loaded cell answers as the killed one would have

#### Scenario: Missing base
- **WHEN** a diff is loaded with no file of its base's digest in reach
- **THEN** `rhizo load` refuses it, naming the digest, and sends nothing

#### Scenario: A chain that loops
- **WHEN** the bases a chain of diffs names lead back to a base already named
- **THEN** `rhizo load` refuses it, naming that digest, and sends nothing

### Requirement: Save flags
`save` SHALL carry its flags (tracked, diff) after a tree flag of 0,
written only when one is set, and the base's export id only with the
diff flag; a tracked save's reply SHALL carry the export id after its
bytes. A diff save naming a base other than the cell's last tracked
save SHALL be refused with its own error code.

#### Scenario: One encoding of each save
- **WHEN** a tracked save, a diff save and a tracked diff save are encoded, and frames with no flag set, an unknown flag, a missing export id or an export id without the diff flag are decoded
- **THEN** each save round-trips through one encoding, a plain `save` keeps the bytes it had without flags, and each malformed frame is refused

### Requirement: Cells without limits under `rhizo up`
`rhizo up` SHALL turn on the rule for cells without a memory limit
(`cell-hierarchy`). With `--unlimited` it SHALL leave it off, SHALL print
that one cell can take all the memory, and SHALL record that in the audit
log. `rhizo ps --tree` SHALL show the rule on each cell without a memory
limit, marked as a default.

#### Scenario: Shown as a default
- **WHEN** a cell runs without `--mem` and another with `--mem 32M`
- **THEN** `rhizo ps --tree` marks the memory of the first as a default and shows `32M` for the second

#### Scenario: No rule, said aloud
- **WHEN** `rhizo up --unlimited` runs
- **THEN** it prints that one cell can take all the memory, and the audit log has a record of it

### Requirement: A cell ended for want of memory says so
When a cell ends because it was refused memory, the audit record of its end
SHALL say whether the rule, a full machine or the cell's own limit refused
it. `rhizo run` SHALL print that with the option that gives the cell memory
of its own, or more of it, `--mem`.

#### Scenario: Ended by the rule
- **WHEN** a cell without `--mem` ends because the rule refused it a page
- **THEN** `rhizo run` says so and names `--mem`

#### Scenario: Ended by its own limit
- **WHEN** a cell with `--mem` ends because a page it needs is past that limit
- **THEN** `rhizo run` gives the limit and names a larger `--mem`

### Requirement: Volume commands
`rhizo up --store FILE` SHALL give the VM a store, making the file if it
is missing and refusing one another VM uses. `rhizo volume create`, `ls`
and `rm` SHALL make, list and remove volumes while the VM runs; removing
one that a cell holds SHALL be refused.

#### Scenario: Volume life
- **WHEN** a volume is created, granted, removed while held, revoked and removed again
- **THEN** the first removal is refused, the second succeeds, and `rhizo volume ls` no longer shows it

#### Scenario: Store in use
- **WHEN** a second `rhizo up` names the store of a running VM
- **THEN** it is refused before a VM starts

### Requirement: Giving a cell a volume
`rhizo run --volume NAME:PATH[:rw]` SHALL grant the volume before the
cell's first instruction, `rhizo grant volume` SHALL grant it to a
running cell, both read-only unless write is asked for, and
`rhizo load --bind-volume LABEL=NAME[:rw]` SHALL bind it to a loaded cell,
telling the user when the volume changed since the save. A scoped client
SHALL be refused all of them.

#### Scenario: Read-only by default
- **WHEN** a cell is run with `--volume data:/data` and another with `--volume data:/data:rw`
- **THEN** the first cannot write under `/data` and the second can

#### Scenario: Scoped client
- **WHEN** a client of a scoped socket asks to grant a volume to a cell of its subtree
- **THEN** it is refused and the refusal is audited

### Requirement: Volumes in the control protocol
Volume requests, and volumes in `run` and `load`, SHALL be part of a
control protocol version of their own; a request that names a volume
SHALL NOT be sent to a kernel of an earlier version.

#### Scenario: Older kernel
- **WHEN** `rhizo` speaking to a kernel of an earlier protocol version is asked to run a cell with a volume
- **THEN** it reports that the kernel is too old and starts nothing

### Requirement: Growing volumes and the store
`rhizo volume grow` SHALL raise a volume's size or files while the VM runs, and
`rhizo volume create --max-size` SHALL say how far it can grow.
`rhizo volume ls` SHALL show each volume's size, the largest it can be and,
while the kernel has it attached, what is used of it. `rhizo up --store-size` larger than an existing store SHALL make it
larger, and a smaller one SHALL be refused. A scoped client SHALL be refused a
growth, and the refusal SHALL be audited.

#### Scenario: Grown over a restart
- **WHEN** a volume is grown, filled past its first size, and the VM is stopped and started again
- **THEN** a cell reads all of it and `rhizo volume ls` shows the new size

#### Scenario: Larger store
- **WHEN** `rhizo up` names an existing store of 1 GiB with `--store-size 2G`
- **THEN** its volumes are as they were and there is room for a new one that did not fit before

#### Scenario: Scoped client asks for a growth
- **WHEN** a client of a scoped socket asks to grow a volume
- **THEN** it is refused, the refusal is audited and the volume is as it was

### Requirement: Room of a new volume
Without `--max-size` a volume SHALL be able to grow to four times its size, but
to no more than a quarter of the largest hole in the store, or to its size if
that is more. With `--max-size` it SHALL get that room or be refused. The reply
SHALL say how far it can grow. Its number of files SHALL be able to grow to the
most a volume can have if the largest hole holds two such volumes, and SHALL
stay as made otherwise.

#### Scenario: Two of a size
- **WHEN** a volume of 4 GiB is made in a new store of the default size without `--max-size`, and then another
- **THEN** both are made

#### Scenario: Largest size that does not fit
- **WHEN** a volume is made with a `--max-size` larger than any hole in the store
- **THEN** it is refused and the store is as it was

### Requirement: Warning of a full host
`rhizo up`, `rhizo volume create` and `rhizo volume grow` SHALL warn when what
all volumes of the store may still take is more than its file system has free,
and SHALL go on.

#### Scenario: More than there is
- **WHEN** a volume larger than the free space of the store's file system is made
- **THEN** it is made, and the command says how much is free and how much the volumes may take
