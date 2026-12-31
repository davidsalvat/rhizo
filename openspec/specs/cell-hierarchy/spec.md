# cell-hierarchy Specification

## Purpose

Defines the tree every cell belongs to: domains rooted at the host's
children, authority that flows down, budgets carved from the parent,
handles whose rights only shrink, channels between cells, cells creating
cells through their kernel endpoint, content sharing bounded by the
domain, copies told apart, and CPU weights, caps and accelerators shared
by the tree. Egress, isolation between domains and the audit log are in
`networking`, `isolation` and `control-plane`.

## Requirements

### Requirement: Ownership tree
Every cell SHALL have exactly one parent: the host, or the cell at whose
request it was created. A cell the host creates SHALL be a child of the
host or of the cell the host names. The children of the host are roots.
Suspending a cell SHALL NOT suspend its children.

#### Scenario: Children of a cell
- **WHEN** the host runs cell A, then runs B with parent A, then suspends A
- **THEN** the tree lists A under the host and B under A, A's domain holds both, and B keeps running

### Requirement: Domains are tenants
A domain SHALL be a tenant: a root the host makes or loads and its
descendants, joined by the copies of its cells, which SHALL stay in their
source's domain (roots among them) unless the host places them
elsewhere. A cell promoted to root SHALL start a domain of its own; one
that goes under an ancestor at its parent's end SHALL stay in its domain.

#### Scenario: Copy of a root
- **WHEN** the host forks root A, then A ends
- **THEN** the copy is a root in A's domain with another number, and the domain lives on with it

### Requirement: Authority flows down
Only a cell's ancestors and the host SHALL be able to suspend, resume,
fork, freeze, kill, re-parent or narrow it, unless a handle was granted.
No operation SHALL let a cell act on itself except by ending, or on an
ancestor. A handle with the control right SHALL never be delivered to the
cell it names or to a descendant of that cell.

#### Scenario: A child turns on its parent
- **WHEN** a child asks the kernel to kill, suspend or promote its parent, its sibling or itself
- **THEN** each request is refused with `EACCES` and nothing changes

#### Scenario: Control handed to the controlled
- **WHEN** a parent sends its child, over a channel, a control handle on that child
- **THEN** the send fails with `EACCES` and the child holds no new handle

### Requirement: Re-parenting
Moving a cell to a new parent or making it a root SHALL be done only by
its parent, an ancestor or the host (or a control handle derived from
one), never by the cell or a descendant. Only the host SHALL move a cell
to another domain. The new parent SHALL NOT be in the cell's subtree, the
cell's egress SHALL become its intersection with the new parent's, and
its reservation SHALL fit the new parent's free budget, or the move fails.

#### Scenario: Moves that are refused
- **WHEN** a cell is moved under its own child, a cell moves itself, or a parent moves a child into another domain
- **THEN** each move is refused and the tree is unchanged

#### Scenario: Narrower parent
- **WHEN** a cell with egress `full` holding a connection to the host's echo server is moved under a parent with egress `none`
- **THEN** its egress becomes `none` and its next call on that connection fails with `ECONNRESET`

### Requirement: Promotion moves resources, never creates them
A cell promoted to root at a cell's request SHALL keep its subtree,
egress policy and reservation, and its former parent's limits SHALL shrink
by that reservation, so the total reserved by roots does not change.

#### Scenario: Parent promotes a child
- **WHEN** a parent with a 64 MiB limit promotes a reserved child of 16 MiB
- **THEN** the child is a root with 16 MiB, and the parent's limit reads 48 MiB

### Requirement: When a parent ends
Each cell SHALL carry a policy, set by its creator and changed only by an
ancestor or the host, for when its parent ends: `cascade`, the default,
ends it and its descendants (suspended ones discarded, templates
dropped), and `promote` keeps it with its subtree. A cell kept SHALL go
under its nearest living ancestor with a CPU cap or an exclusive CPU set,
in its domain, and become a root if it has none; it SHALL end if that
ancestor has no room for it. No cell SHALL be left without a parent.

#### Scenario: Cascade
- **WHEN** a parent with a running, a suspended and a frozen child, one with a grandchild, exits
- **THEN** all of them end, their snapshots and template are gone, and every frame and reservation comes back

#### Scenario: Promote
- **WHEN** a parent whose child has the policy `promote` exits, and no ancestor of it has a CPU cap or an exclusive CPU set
- **THEN** the child keeps running as a root with its own subtree

#### Scenario: Under a capped ancestor
- **WHEN** a root capped at 0.5 CPU has a child, that child has one of policy `promote`, and the first child exits
- **THEN** the cell kept is a child of the root, with the domain and number it had, and the two together get at most 0.5 CPU

### Requirement: Budgets carved from the parent
A child's limits on memory, CPU time, sockets and descendants SHALL be
carved from its parent's free budget when it is created: refused if they
do not fit, given back when it ends (CPU time less what it used).
What a cell used counts from where it is placed: a cell the host loads and
places under a parent, and a copy, SHALL start from none. A cell SHALL
create children only while its limits on memory, sockets and descendants
are finite, so a subtree never holds more than its root got.

#### Scenario: Fork bomb
- **WHEN** a cell with a limit of 8 descendants and 64 MiB makes children that each try to make children without end
- **THEN** at most 8 cells are made in its subtree, the rest are refused, another domain runs undisturbed, and everything comes back when the subtree ends

#### Scenario: CPU time spent through children
- **WHEN** a cell with a CPU time limit has children spin for it one after another, and each ends: killed, suspended and its snapshot dropped, made a template and dropped, with a parent below the cell, or while the cell is suspended
- **THEN** the CPU time each used is gone from what the cell and its next children may use, and the rest of each child's limit comes back

#### Scenario: CPU time used elsewhere
- **WHEN** a file whose cell used more CPU time than the limit it gets is loaded and placed under a parent, runs there and ends, and so does a copy of a template whose cell used most of its limit
- **THEN** each may use its whole limit there, and the parent pays only for what it used there

### Requirement: Reserved children only
Every child's limits SHALL be reserved in full from its parent's budget
when it is made; no child SHALL draw from a pool shared with its
siblings. A child's refusals SHALL depend only on its own use. The
budget record SHALL carry a mode field, always `reserved`, so that other
modes can be added by a later change.

#### Scenario: Reserved siblings do not see each other
- **WHEN** a reserved child takes memory until refused while its reserved sibling probes how much it can take, and again with the first idle
- **THEN** the sibling gets exactly as much both times

### Requirement: Reserved roots
A root with a memory limit SHALL have it reserved: the kernel SHALL refuse
a reserved root whose limits, added to those of the other reserved roots,
exceed what cells can take, and SHALL NOT let an unlimited root or the
kernel's caches take memory a reserved root has not used, its module budget
and its children's limits included. A limit that changes SHALL be admitted
for what it grows by. Socket and descendant limits SHALL be admitted the
same way against the kernel's pools.

#### Scenario: Unlimited neighbour
- **WHEN** an unlimited root takes memory until refused next to a reserved root of 32 MiB
- **THEN** the reserved root can still take all of its 32 MiB

#### Scenario: Budget not used yet
- **WHEN** an unlimited root takes memory until refused next to a reserved root of 48 MiB with a module budget of 16 MiB it has not used, and the reserved root then adds a module of 4 MiB
- **THEN** the module is made and runs

#### Scenario: Memory promised to modules
- **WHEN** nothing is free but what is set aside for that reserved root, and a root of 8 MiB is asked for
- **THEN** it is refused

#### Scenario: Limits that change
- **WHEN** nothing else is free and the limit of a reserved root is raised, or lowered by no more than it has unused
- **THEN** raising it is refused and lowering it is not

### Requirement: Everything a cell takes is charged
The memory a cell's actions take SHALL count against its memory limit:
pages and page tables, file data and names, thread and socket records,
socket queues and network buffers, channel queues, and the file pages its
domain keeps.

#### Scenario: Files count
- **WHEN** a cell with an 8 MiB memory limit writes a file until refused
- **THEN** it is refused with `ENOSPC` or `ENOMEM` having taken at most 8 MiB in all

### Requirement: No ambient authority
A new cell SHALL hold no handle but those its creator gives it, and a
loopback network of its own that no other cell shares: no channel, no
cell handle, no view, no kernel endpoint and, by default, egress `none`.

#### Scenario: A new cell looks around
- **WHEN** a cell created with no grants lists `/run/rhizo`, connects to every loopback port and opens every descriptor number up to 1023
- **THEN** it finds only an empty `inbox` and `generation`, every connection is refused, and only its own descriptors open

### Requirement: Handles and rights
A handle SHALL name one kernel object with rights: on a cell observe,
input, message and control; on a channel endpoint send, receive and
carry; on a view read and write; on an accelerator infer, compute and
stats; on the kernel endpoint spawn, channel, derive, revoke and
narrow. A cell SHALL use handles only through
descriptors and entries of `/run/rhizo`; a handle's number, sent as
bytes, SHALL confer nothing.

#### Scenario: A number is not a handle
- **WHEN** a cell writes the descriptor number of its channel endpoint to another cell, which uses that number
- **THEN** the number names nothing or one of the receiver's own descriptors

### Requirement: The rhizo directory
`/run/rhizo` SHALL be kept by the kernel in the cell's own tree, with
`chan/<label>` (endpoints), `cell/<label>` (cell handles), `inbox` and
`kernel` when granted. A cell MAY list, open and connect its entries and
unlink one to drop the handle; creating, renaming or writing entries
SHALL fail with `EROFS`.

#### Scenario: Rename refused
- **WHEN** a cell renames `/run/rhizo/chan/tools`
- **THEN** it receives `EROFS` and the entry is unchanged

#### Scenario: Endpoint dropped
- **WHEN** a cell unlinks `/run/rhizo/chan/tools` and closes its descriptors of it
- **THEN** it holds the handle no more, and the cell at the other end reads what was queued, then end of file

### Requirement: Attenuation
A cell SHALL be able to derive from a handle another holding a subset of
its rights (for a view, also a subdirectory), and no request SHALL give a
cell more rights than it holds.

#### Scenario: Asking for more
- **WHEN** a cell holding a cell handle with observe only asks to derive one with control
- **THEN** the request fails with `EACCES`

### Requirement: Transfer over channels
A handle SHALL move between cells only as `SCM_RIGHTS` on an endpoint with
the carry right; the receiver SHALL hold a handle derived from the
sender's. Descriptors of files, pipes, sockets, `epoll` instances and the
kernel endpoint SHALL NOT be sent (`EPERM`).

#### Scenario: A socket to the outside
- **WHEN** a cell with egress `full` sends a connected TCP socket to a cell with egress `none`
- **THEN** `sendmsg` fails with `EPERM` and the receiver gets nothing

### Requirement: Revocation
A cell SHALL be able to revoke every handle derived from one it holds,
and an ancestor or the host any handle granted by a cell of its subtree,
at once: a revoked endpoint SHALL read end of file and fail writes with
`EPIPE`, a revoked cell handle SHALL refuse operations with `EACCES`, and
a revoked view SHALL disappear. Dropping a handle SHALL NOT revoke the
handles derived from it: they stay revocable by whoever could revoke them
before.

#### Scenario: Revoked while passed on
- **WHEN** A grants B a channel, B passes it to C, and A revokes it
- **THEN** both B and C read end of file on it and their writes fail with `EPIPE`

#### Scenario: Passed on, then closed
- **WHEN** A grants B a channel, B passes it to C and closes its own, and A revokes it
- **THEN** C keeps using the channel until A's revocation, then reads end of file on it

### Requirement: Exposure ceilings
Each cell SHALL have an exposure ceiling, an egress policy at least its
own, set by its creator and only narrowed. The kernel SHALL refuse
(`EACCES`) a grant, transfer, accepted channel, creation or move after
which information could flow from a cell, through cells
that are not its ancestors, to a cell whose egress exceeds that ceiling.

#### Scenario: No proxy to the internet
- **WHEN** a parent with egress `full` grants a channel between its child with `none` and its child with `full`
- **THEN** the grant is refused, and is accepted once the parent raises the first child's ceiling to `full`

### Requirement: Channels
A channel SHALL join two endpoints and carry messages of at most 64 KiB
and 16 handles, copied by the kernel, with at most 64 messages and
256 KiB queued per endpoint, room its creator reserves from its memory
limit. No memory SHALL be shared through a channel, and a full queue
SHALL block or fail with `EAGAIN`, never with a memory error.

#### Scenario: Bounded queue
- **WHEN** a cell sends 64 messages on a non-blocking endpoint whose peer does not read, then one more
- **THEN** the 65th fails with `EAGAIN`, and once the peer reads one the next send succeeds

### Requirement: Channels as descriptors
An endpoint SHALL behave as a connected `AF_UNIX` `SOCK_SEQPACKET` socket:
each write sends one message, each read takes one, and `poll`, `epoll`,
non-blocking mode, `sendmsg`/`recvmsg` and end of file work as on Linux.
`connect` to, or `open` of, `/run/rhizo/chan/<label>` SHALL give a
descriptor of it.

#### Scenario: Unmodified Python
- **WHEN** a CPython cell connects a `SOCK_SEQPACKET` socket to `/run/rhizo/chan/peer`, waits on it with `selectors`, and exchanges messages with another cell
- **THEN** each message arrives whole and in order, and closing one end gives the other end of file

### Requirement: Opening a channel to a cell
A cell holding the message right on another SHALL open a new channel to
it by connecting to `/run/rhizo/cell/<label>`; the other end SHALL wait on
the target's `/run/rhizo/inbox`, which behaves as a listening
`SOCK_SEQPACKET` socket.

#### Scenario: Accepting from the inbox
- **WHEN** a cell with the message right connects to its handle on a server cell, which accepts on its inbox
- **THEN** both ends exchange messages, and a cell without the right gets `EACCES`

### Requirement: Observing a cell
A cell holding the observe right on another SHALL read, through `open`
of `/run/rhizo/cell/<label>` for reading, the other cell's output from
then on and then how it ended, as control-protocol frames, followed by
end of file. The observed cell SHALL never wait for its observers: a
frame that does not fit is dropped.

#### Scenario: Observer and writer
- **WHEN** a cell observes an agent started with standard input, and another cell writes a line to it through its input handle
- **THEN** the agent reads the line, and the observer reads the agent's answer, then its exit status, then end of file

#### Scenario: Handle revoked
- **WHEN** an observer's handle is revoked while it reads
- **THEN** it reads end of file, and the handle refuses every use with `EACCES`

### Requirement: Giving a cell input
A cell holding the input right on another SHALL write, through `open` of
`/run/rhizo/cell/<label>` for writing, messages delivered whole into the
other cell's standard input, without ever making that cell wait: past
the channel's bound a write is dropped. Each channel a cell opens through
a cell handle SHALL be counted against its memory until it ends.

#### Scenario: No input from the host
- **WHEN** a cell writes through its input handle to a cell started without standard input
- **THEN** its next writes fail with `EPIPE`

#### Scenario: Room counted
- **WHEN** a cell whose memory limit cannot hold a channel's room connects to or opens its handle
- **THEN** it is refused with `ENOMEM` and no channel is made

### Requirement: Control handles
A cell holding the control right on another SHALL be able to do to it
what that cell's parent may (suspend, kill, re-parent, narrow), never
what only the host may. The kernel SHALL refuse, whoever asks, to grant
a control handle to the cell it names or to a descendant of it.

#### Scenario: Killing through a control handle
- **WHEN** the host grants a cell a control handle on a sibling root, and the cell asks to kill it
- **THEN** the sibling and its subtree end, while the same request without the handle is refused with `EACCES`

### Requirement: Promotion keeps exposure within ceilings
A move of a cell that takes it away from an ancestor, promotion
included, SHALL pass the exposure check before the cell takes any
private copy, and SHALL be refused with `EACCES`, changing nothing, if a
handle would then let information flow from it to a cell whose egress
exceeds its ceiling. A promotion at the parent's end that the check
refuses SHALL end the cell instead.

#### Scenario: An ancestor observes
- **WHEN** a root with egress `full` holds an observe handle on its child with ceiling `none`, and the child is promoted
- **THEN** the promotion is refused and the tree is unchanged; at its parent's end such a child ends instead of becoming a root

### Requirement: Kernel endpoint
A cell given `/run/rhizo/kernel` SHALL be able to send it requests in the
control protocol's frames to create a child, make channels, derive and
revoke handles, and narrow, re-parent or promote its descendants, each
needing the matching right of the endpoint (`narrow` for narrowing,
re-parenting and promoting); a malformed request SHALL be refused without
harm.

#### Scenario: Missing right
- **WHEN** a cell whose kernel endpoint lacks the spawn right asks for a child
- **THEN** the request is refused and no cell is made

#### Scenario: Malformed request
- **WHEN** a cell sends its kernel endpoint a message that is no request (cut short, of another version, of a kind no cell sends, or naming a handle neither its message nor its `/run/rhizo` holds)
- **THEN** it is refused with its reason and nothing changes

#### Scenario: The endpoint stays with its cell
- **WHEN** a cell sends its kernel endpoint as a handle, to another cell or to the kernel
- **THEN** the message is refused with `EPERM` and no handle is made

### Requirement: Children made by a cell
A child made at a cell's request SHALL be its child: a fork of it, a copy
of a template it holds a control handle on, or a program from its own
files; with limits carved from its budget, egress within its own, a
loopback network of its own, and only the handles the request passes. The creator SHALL receive a control handle on it. A child
that would get no memory (`ENOMEM`), no CPU time (`ETIME`), or a channel
and no socket for it (`ENOBUFS`) SHALL be refused.

#### Scenario: Child spawned from inside
- **WHEN** a cell with the spawn right forks itself into a child with 16 MiB and egress `none`, passing one channel
- **THEN** the child runs with those limits and that egress, holds only that channel, and the parent holds a control handle on it

#### Scenario: A child that could not run
- **WHEN** a cell asks for a child with no memory, with no CPU time, or with a channel and no sockets
- **THEN** each request is refused with the error of what is missing, and no cell is made

### Requirement: Limits of the hierarchy
The kernel SHALL bound: tree depth to 16 below the host, children of one
cell to 1024, handles per cell to 256, derivation chains of a grant to 16,
channels a cell holds to 128, channels waiting in an inbox to 64, rules in
an egress policy to 64, entries in the host's deny floor to 64, and labels
to 64 bytes. A request past a bound SHALL fail with its reason (`EMLINK`
for depth and chains, `EMFILE` for handles and channels, `EINVAL` for
sizes) and change nothing.

#### Scenario: Too deep
- **WHEN** cells make children down to depth 16 and the deepest asks for one more
- **THEN** it is refused with `EMLINK`, and every cell of the chain keeps running

### Requirement: Failures leave a consistent tree
A refused or failed tree operation SHALL change nothing: no cell made in
part, no reservation taken, no handle granted. If the host's link is lost,
cells SHALL keep running, requests waiting for the host SHALL be refused
at their deadline, and audit records SHALL be kept up to the kernel's
bound and the rest counted as dropped.

#### Scenario: Fork that cannot finish
- **WHEN** a fork into four copies runs out of memory after making two
- **THEN** the two are undone, the parent's free budget is what it was, and the request reports the memory error

### Requirement: Content sharing stays in its domain
The kernel SHALL share a frame by content (page cache, file pages,
frames a snapshot refers to, and any later cache keyed by content) only
between cells of one domain, with the domain's identifier in the key.
It SHALL never merge frames by scanning memory. A cell that leaves its
domain SHALL first take private copies of the pages it shares with it,
public objects' pages excepted, or the move SHALL fail with `ENOMEM`.

#### Scenario: Same file in two domains
- **WHEN** cells of two domains map the same page of a private file copied into both, and a cell of the first domain maps it again
- **THEN** each domain holds its own frame for it, and the first domain's second map shares its first frame

#### Scenario: Promoted cell
- **WHEN** a cell forked inside a domain is promoted to root and its former sibling writes every page they shared
- **THEN** the promoted cell already held private copies, and its writes to those pages copy nothing

### Requirement: Public objects
Across domains the kernel SHALL share only public objects: executables
and libraries of the host's file sets, read-only template and index
files, and templates the host published. They SHALL be immutable, and
the pages of their mapped files SHALL be loaded when published and kept
until withdrawn and unmapped, so a cell's map of one never depends on
another domain. A write SHALL make the writer's file private.

#### Scenario: Library in two domains
- **WHEN** cells of two domains map the same published library, and one of them maps it again after the other ended
- **THEN** both map one frame per page, and every map is a hit

### Requirement: Published pages give way to cells
Short of memory, the published pages no cell maps SHALL give way, as
executables kept loaded do. A domain that maps one later SHALL keep its
own copy, never one filled for every domain on demand.

#### Scenario: Short of memory
- **WHEN** a cell needs frames that only published pages no cell maps hold
- **THEN** those pages give way and the cell gets its frames, while the published pages a cell maps stay

### Requirement: Copy generation
Each cell SHALL have a 64-bit copy generation, readable in
`/run/rhizo/generation` (8 bytes, little endian), that changes in every
copy of a fork or a template, every load of a snapshot file and every
resume, and that nothing else changes; the source of a fork SHALL keep
its value.

#### Scenario: Fork
- **WHEN** a cell reads its generation, is forked into two copies, and each reads it
- **THEN** the source reads the same value as before, and each copy reads a value unlike the source's

### Requirement: Copies draw different random numbers
The CPython and Node.js templates the project ships SHALL reseed their
user-space generators when their copy generation changed since warm-up,
from the copy's own `getrandom`, so that no two copies of one template,
and no two loads of one snapshot file, draw the same sequence.

#### Scenario: Two children of one template
- **WHEN** two cells are copied from a CPython template frozen after `import random`, and each prints `random.random()` and `os.urandom(16)`
- **THEN** the two copies print different values for both

#### Scenario: Node.js template
- **WHEN** two cells are copied from a Node.js template frozen after its warm-up, and each prints `Math.random()` and `crypto.randomUUID()`
- **THEN** the two copies print different values for both

### Requirement: Published templates hold no secrets
The host SHALL be able to publish a template so that copies of it placed
in other domains share its frames, and only a published template SHALL
share frames with copies in more than one domain. The kernel SHALL refuse to publish a template of a
cell that connected through the network card or received a message, a
handle or a view, unless the host attests it holds no secret; the
attestation SHALL be audited.

#### Scenario: Tainted template
- **WHEN** the host publishes a template of a cell that connected to the host's echo server, then the same with an attestation
- **THEN** the first is refused and the second is accepted with an audit record naming the attestation

#### Scenario: Unpublished template in another domain
- **WHEN** the host places a copy of an unpublished template under a cell of another domain
- **THEN** the copy is a full copy that shares no frame with the template, public objects excepted

### Requirement: Accounting charges the using cell
Memory, file data, kernel records and CPU time SHALL be charged only to
the cell that takes them, never to each ancestor: a subtree SHALL be
bounded by the limits reserved from its parent, and socket buffers SHALL
be charged at their full size when the socket is made.

#### Scenario: Deep tree
- **WHEN** a cell at depth 15 and a root each take memory page by page until refused
- **THEN** each is refused at its own limit, and the deep cell's ancestors' free budgets are unchanged

### Requirement: CPU weights between domains
Each cell SHALL have a CPU weight from 1 to 10,000 (default 100). Busy
domains SHALL share each CPU in proportion to their roots' weights
whatever their numbers of cells, and cells of a domain by their weights
flattened along the tree; an idle part's share SHALL go to the busy
ones. The time a cell runs SHALL count on every CPU that runs its
threads, up to and including the slice it ends in.

#### Scenario: Many cells do not buy CPU
- **WHEN** on one CPU a domain of 16 spinning cells and a domain of one spinning cell, with equal weights, run for 2 s
- **THEN** each domain gets half the CPU within 5 %

#### Scenario: A cell that ends within its slice
- **WHEN** a cell under an idle parent spins and exits before its slice ends
- **THEN** the time it ran is charged to its domain

### Requirement: CPU caps per subtree
A cell MAY have a CPU cap, a rate (such as 1.5 CPUs) bounding its whole
subtree over each period of 100 ms. A child's cap SHALL be at most its
parent's, caps SHALL only narrow, and a subtree that used its cap SHALL
not run until the next period, except for the slices its CPUs are in
when the cap is used up. The time of every CPU that runs a cell's threads
SHALL count.

#### Scenario: Capped subtree
- **WHEN** a subtree capped at 0.25 CPU spins next to an idle CPU
- **THEN** it gets at most 25 % of the CPU plus one time slice per period

#### Scenario: Threads on several CPUs
- **WHEN** a cell capped at 0.25 CPU spins with four threads next to idle CPUs
- **THEN** its threads together get at most 25 % of one CPU plus one time slice per period for each CPU that runs them

### Requirement: Accelerators are capabilities
A cell SHALL reach an accelerator only through a handle with the rights
`infer`, `compute` or `stats`, narrowed only by derivation to fewer
rights, fewer models or a smaller budget, with device memory, KV bytes,
device time and sessions as budgets carved from the parent's. No handle
SHALL name a device or partition, a non-isolated device SHALL serve one
domain at a time, and a copy SHALL not inherit the handle.

#### Scenario: Asking for more
- **WHEN** a cell holding an accelerator handle with `infer` on one model derives one with `compute`, and one listing another model
- **THEN** both derivations fail with `EACCES`, and a cell with no grant finds no accelerator under `/run/rhizo`

#### Scenario: Copy of a cell with a handle
- **WHEN** a cell holding an accelerator handle is forked by its parent
- **THEN** the copy holds no accelerator handle, and opening a new session in it fails

### Requirement: Accelerator budgets carved by derivation
An accelerator handle SHALL carry its budgets and the models it lists, at
most 64. A derived handle's budgets SHALL be carved from what its source
has free (its budgets less what was derived from it and what its own
sessions use) and come back when it is revoked; a derivation past that
SHALL fail with `EDQUOT` and change nothing. The host's grants of an
accelerator SHALL fit the capacity it registered for it.

#### Scenario: Carving a budget
- **WHEN** a cell holding a handle with 4 sessions derives one with 2 for a child while one of its own sessions is open, then asks for 2 more
- **THEN** the first derivation succeeds, the second fails with `EDQUOT`, and once the child's handle is revoked the same derivation succeeds

### Requirement: What a restored cell counts
A cell resumed in place SHALL count from then on what it counted when it
was suspended, less what was given back for it meanwhile; one restored
from bytes SHALL count its pages, files, names, sockets and pipes. Private
copies a cell takes as it leaves its domain SHALL count beside its files.

#### Scenario: Filled again
- **WHEN** a cell with an 8 MiB memory limit fills it with a mapping and a file, is suspended and resumed three times, lazily or eagerly, in place or from its snapshot's bytes, and writes on
- **THEN** it is refused as before the first suspend, and still runs

#### Scenario: Past its limit
- **WHEN** a restored cell counts more than its memory limit
- **THEN** it keeps what it has and gets no more, as one whose limit was lowered: calls that need memory fail, and a stack growth, or a first write to a page of the page cache, ends it

#### Scenario: Promoted beside its files
- **WHEN** a child that filled its limit with pages and a file, and shares pages with a sibling, is promoted to root by the host
- **THEN** its files still count beside its private copies

### Requirement: Pages still in the snapshot count
The pages of a restored cell that are still in its snapshot SHALL count
from the resume on, but for those that others share then, and from the
moment a cell without a memory limit gets one. Bringing one back SHALL NOT
be refused for the limit and SHALL NOT change the count, except that one
others shared and no longer do SHALL count from then on; unmapping one
SHALL take it off the count. A page touched when the machine has no frame for it SHALL end the
cell, as any fault that finds none.

#### Scenario: Unmapped before it is back
- **WHEN** a cell that filled its limit is resumed lazily, and unmaps half of a mapping and replaces the other half before their pages are back
- **THEN** it can write as many bytes more as it unmapped, less what it counts past its limit

#### Scenario: The other holder ends
- **WHEN** a cell that shares its pages with a copy of it is resumed lazily, fills its limit, and touches those pages after the copy ended
- **THEN** it gets them back, they count, and it has no more room

#### Scenario: Limited before its pages are back
- **WHEN** a cell without a memory limit is resumed lazily and gets a limit before it runs
- **THEN** what it counts includes the pages still in its snapshot at once

### Requirement: An entry names only its own handle
An entry of `/run/rhizo` whose handle was revoked or ended SHALL reach no
other handle, whatever the kernel gave its number to since: opening it or
naming it in a request SHALL fail, and removing it SHALL drop no handle.

#### Scenario: A number given again
- **WHEN** a cell's handle is revoked, another handle takes its number, and the cell opens, connects to and removes its old entry
- **THEN** each open and connect is refused, the removal succeeds, and the other handle still works

### Requirement: No limit is taken off a cell that gave part of it away
The kernel SHALL refuse to leave a cell that has children or a module budget
without a memory, socket or descendant limit, and SHALL say why.

#### Scenario: No limits with a module budget
- **WHEN** the operator asks for no memory limit (`rhizo policy`) for a cell with a module budget
- **THEN** it is refused, saying that its limits hold the budget and to give it others, and its limits stay

### Requirement: Limits changed while suspended
A cell the host holds suspended SHALL have, once resumed, the limits and
policies its place in the tree has then, not those it was suspended with.
While suspended it SHALL count for the memory and sockets it holds and the
CPU time it has used, and what is set aside for it SHALL follow its memory limit.

#### Scenario: Lowered and raised
- **WHEN** a suspended cell's limit on memory, sockets or CPU time is lowered, or its memory limit raised, and it is resumed
- **THEN** it gets as much as the new limit says, and no more

#### Scenario: Below what it holds
- **WHEN** the host sets a suspended cell's limit on memory or sockets below what the cell holds, or places a child under it that needs part of that
- **THEN** it is refused, as while the cell runs, and nothing changes

#### Scenario: What is set aside
- **WHEN** a suspended cell's memory limit is changed twice and it is resumed
- **THEN** after each step what its limit leaves unused is set aside, once

#### Scenario: Policies
- **WHEN** a suspended cell gets a deadline, a network budget, an egress policy or an exclusive CPU set, and is resumed
- **THEN** each holds from its resume on

### Requirement: Promotion sheds no limit
A cell that becomes a root at a cell's request or at its parent's end
SHALL keep the least time left among its own deadline and its former
ancestors', with that deadline's action, and SHALL take its CPU weight
from its former root's, which gets it back when the promoted cell ends.
A promotion by the host SHALL be bound by none of its former ancestors'
limits, and its audit record SHALL name those the cell left.

#### Scenario: A copy promoted before the deadline
- **WHEN** a cell with 300 ms left and the action `kill` forks itself and promotes the copy
- **THEN** the copy is killed when the same 300 ms are up

#### Scenario: Promoted copies weigh no more
- **WHEN** a cell of weight 100 promotes three copies of itself and all spin beside another domain of weight 100 on one CPU
- **THEN** the four together get half of the CPU within 5 %

#### Scenario: The weight comes back
- **WHEN** a root of weight 100 promotes a copy of itself, and the copy ends
- **THEN** the root's weight is 100 again

#### Scenario: Suspended while its parent ends
- **WHEN** a suspended cell of policy `promote` has a parent with a deadline, the parent exits, and the cell is resumed
- **THEN** it runs for no longer than its parent had left

### Requirement: Promotion stays within CPU caps and sets
A cell's request to promote a cell out of a subtree with a CPU cap, or
out of a domain with an exclusive CPU set, SHALL be refused with `EACCES`
and audited. The cells that a capped cell leaves at its end SHALL
together never get more than its cap; one whose part would be nothing
ends. The cells that a root with an exclusive set leaves at its end SHALL
run on the shared CPUs.

#### Scenario: Promoting out of a capped subtree
- **WHEN** a cell capped at 0.25 CPU asks to promote its child
- **THEN** the request fails with `EACCES`, the child stays where it is, and an audit record names the cap

#### Scenario: The capped cell ends
- **WHEN** a root capped at 0.5 CPU with two children of policy `promote` exits, and both spin
- **THEN** each is a root capped at 0.25 CPU

#### Scenario: Out of an exclusive set
- **WHEN** a root with the exclusive CPU set 2-3 asks to promote its child, then a cell between that root and a child of policy `promote` exits
- **THEN** the request fails with `EACCES`, and the cell kept is a child of the root and runs on CPUs 2 and 3 only

### Requirement: Cells without a memory limit leave memory free
Where the host turns the rule on at boot, the kernel SHALL refuse memory to
a cell without a memory limit when it would then hold more than three times
the memory left free for cells, not counting what is set aside for cells
with a limit. The refusal SHALL be the one the cell gets when the machine is
full. The rule SHALL set nothing aside. Without the option there SHALL be no
such rule.

#### Scenario: One cell takes all it can
- **WHEN** a cell without a memory limit takes memory until refused
- **THEN** it holds at most 75 % of what was free for cells, and a new cell runs to its end beside it

#### Scenario: Several do
- **WHEN** two cells without a memory limit, one after the other, take memory until refused
- **THEN** a sixteenth of what was free for cells is left, and a new cell runs to its end

### Requirement: Only a memory limit sets memory aside

The rule for cells without a memory limit SHALL promise no room: several of
them MAY leave too little for a new program. Only a memory limit SHALL set
memory aside.

#### Scenario: A limit beside a runaway

- **WHEN** a cell has a memory limit and one without a limit takes all it can
- **THEN** the cell with the limit still gets all of its own

### Requirement: Copies under the rule for cells without a limit
The kernel SHALL count the memory a cell without a memory limit takes to copy
pages, file data and file tables it shares, and SHALL refuse a copy that would
take that count past three times what is then left free, or past twice for file
data and tables. What the cell holds besides SHALL NOT count there. Only the
host SHALL be able to set the count back to zero.

#### Scenario: Copies write what they share
- **WHEN** a cell without a memory limit and its copy, or two cells of a template, write pages they share, one after another
- **THEN** one is refused a page once it copied three times what is left free, and a new cell still runs

#### Scenario: A big cell is forked
- **WHEN** a cell at the most the rule lets it hold is forked three times, and each of the four writes a little of what it shares
- **THEN** all four go on

#### Scenario: Asking for copies clears nothing
- **WHEN** a cell without a memory limit asks for a copy of itself, which is refused, between its writes to pages it shares
- **THEN** it is refused a page as if it had not asked

### Requirement: Giving back under the rule for cells without a limit
A page or file data that a cell without a memory limit gives back SHALL count
as given back only when no other cell and no view of a cell's files holds it.

#### Scenario: Giving back what others hold
- **WHEN** a copy of a cell without a memory limit takes memory until refused, unmaps as much of what it shares, and starts again
- **THEN** a sixteenth of what was free for cells is left

#### Scenario: Trading or rewriting a shared file
- **WHEN** a copy of a cell without a memory limit shares a file of half the memory and truncates it to write another, or writes it again, until refused
- **THEN** the write fails with `ENOSPC`, the cell goes on, and a sixteenth of what was free for cells is left

#### Scenario: A file mapped and emptied
- **WHEN** a cell without a memory limit writes a file of its own, maps it, empties it and unmaps it, many times
- **THEN** it holds no more for it than before

### Requirement: Coming back under the rule for cells without a limit
The rule SHALL NOT keep the kernel from ending, suspending, resuming or
copying a cell. A cell that comes back holding more than the rule allows
SHALL keep all it had and get no more.

#### Scenario: Suspended at the most it may hold
- **WHEN** a cell at the most the rule lets it hold is suspended, resumed and forked
- **THEN** each succeeds and every page reads as before

#### Scenario: Back with more than the rule allows
- **WHEN** a file whose cell holds more than the rule allows in this VM is loaded and resumed
- **THEN** the cell reads all its pages and is refused more

### Requirement: Volumes are capabilities
A cell SHALL reach a volume only through a grant made by the host, at the
path it names, with the right to read or to read and write. Such a grant
SHALL follow the rules of live views: the exposure check on every flow
from a writer to a reader, revocation at any time, and nothing reachable
outside the volume. No derived grant SHALL hold a right its source lacks.

#### Scenario: Read-only grant
- **WHEN** one cell holds a volume read-write and another read-only
- **THEN** the second reads the first's changes at once and its writes, renames and removals fail with `EROFS`

#### Scenario: Revoked
- **WHEN** a volume is revoked from a cell that has a file of it open
- **THEN** its mount point is an empty directory, its descriptor fails with `EIO`, and other holders go on

#### Scenario: Not past a ceiling
- **WHEN** a cell with egress `full` holds a volume for reading and the host grants it read-write to a cell whose exposure ceiling is `none`
- **THEN** the grant is refused

### Requirement: A copy counts what it changed until it ends
What a cell with a memory limit counts for a file, a directory, a pipe or the
like that it got from its template and copied to change it SHALL count until the
cell ends or is suspended. So SHALL what it copies of what it still shares after
it joined another domain. What it shares only with its own forks SHALL count
until they let go of it.

#### Scenario: A copy of a template was written input
- **WHEN** a copy of a template with unread input is written more input, and then makes a file at its limit
- **THEN** it counts the old bytes until it ends

#### Scenario: A fork that joins another domain
- **WHEN** a fork was written input its source had unread, is placed in another domain, and its source ends
- **THEN** it counts the old bytes until it ends

#### Scenario: A move that is refused
- **WHEN** a fork was written input its source had unread, and its place in another domain is refused for want of memory
- **THEN** it counts as before, and once its source ended, what it counts for the old bytes goes when its limit is short

#### Scenario: A new cell that is placed
- **WHEN** a new cell is placed, makes a file, forks and changes the file, and the fork ends
- **THEN** it counts what one that was not placed does

#### Scenario: A copy that forks and changes the same
- **WHEN** a copy of a template changes a file, and does so again after each of three forks of it, which end
- **THEN** it counts as much after the third as after the first
