# cell-modules Specification

## Purpose
Defines modules: runtimes and libraries a cell adds as connected child
cells copied from templates, how they are signed, approved, built and
loaded, and the limits and budgets that bound them.

## Requirements

### Requirement: Modules are connected child cells
Adding a module to a cell SHALL copy the module's template as a child of
that cell, with limits carved from its module budget, joined to it by a
channel at `/run/rhizo/chan/<label>`, with a control handle at
`/run/rhizo/cell/<label>`. Nothing of the module SHALL be mapped into the
cell itself, and killing the child SHALL remove the module and give its
budget back.

#### Scenario: numpy as a capability
- **WHEN** an agent adds `numpy` and sends a computation over the module's `repl:python` channel
- **THEN** it reads the result, its own memory map is unchanged, and killing the child gives back its budget

### Requirement: Module children reseed
A module's server SHALL check its copy generation before each request
and, when it changed since the warm-up, reseed the generators its
interpreter keeps in memory before running anything, so that no two
children of one module template draw the same numbers.

#### Scenario: Two agents add python
- **WHEN** agents in two domains each add `python` and evaluate `random.random()` over its `repl:python` channel
- **THEN** the two answers differ

### Requirement: Module templates are public
A loaded module SHALL be published (`add-cell-hierarchy`, public
objects): shared across domains, its mapped pages loaded at
publication. A builder's per-build token SHALL be dead before the
builder is frozen, and the operator's signature SHALL be the attestation
that the template holds no secret.

#### Scenario: Token after the freeze
- **WHEN** a builder is frozen and a copy of its template sends a request with its build token to the package proxy
- **THEN** the proxy answers `403` and logs it

### Requirement: Sub-templates share their base
A module made from another SHALL be a copy of its base's template,
frozen after its installation, sharing copy-on-write every page it did
not write, and a request for it SHALL make one child from the deepest
template that provides it.

#### Scenario: pandas over numpy over python
- **WHEN** an agent adds `pandas` while `python+numpy+pandas` is loaded on top of `python+numpy` and `python`
- **THEN** one child is made, and its private memory before any work is only what the pandas layer wrote

### Requirement: File-only modules are views
A module made only of files SHALL be given as a read-only snapshot view
mounted at `/opt/modules/<name>`, in the cell or in its child that the
manifest names.

#### Scenario: A dataset module
- **WHEN** an agent adds a file-only module
- **THEN** its files read under `/opt/modules/<name>` and writes there fail with `EROFS`

### Requirement: Module requests
A cell SHALL ask for a module through its kernel endpoint with the
`modules` right. The kernel SHALL refuse a module absent from the cell's
whitelist (`EACCES`), absent from its module table (`ENOENT`), whose
limits do not fit what is left of the module budget (`EDQUOT`), or whose
requested egress exceeds the cell's.

#### Scenario: Refusals
- **WHEN** an agent asks for a module not on its list, one over its budget of children, and one asking for `full` egress while its own is `model`
- **THEN** each is refused with its reason and no cell is made

### Requirement: Module policy
A cell's module policy SHALL hold a budget for all its modules (children,
memory, CPU time, sockets), carved from its limits when it is made, an
approver (parent or host), and entries naming a module, a version prefix,
caps within the budget, whether each add needs approval and whether
egress within the cell's needs none. A child's policy SHALL be a subset
of its parent's.

#### Scenario: Subset for a child
- **WHEN** an agent gives its child a policy naming a module its own policy lacks
- **THEN** the child's creation is refused

### Requirement: Module children start with nothing
A module child SHALL get an empty module policy (no entries, a zero
budget) and a kernel endpoint without the `spawn` right unless the add
request delegates a policy to it. Every `add` it sends with that empty
policy SHALL be refused with `EACCES`, make no cell, and leave an audit
record.

#### Scenario: Module asks the kernel
- **WHEN** a module child added without delegation sends `add` for `python` on its kernel endpoint
- **THEN** it is refused with `EACCES`, no cell is made, the agent's module budget is unchanged, and the audit log records the refusal

### Requirement: The agent adds siblings for its modules
A module child SHALL get further capabilities only through its agent:
the agent MAY add the module as its own child, a sibling of the
requester, carved from its own module budget, and pass the requester its
endpoint of the channel to the sibling over the channel joining them, as
`SCM_RIGHTS`.

#### Scenario: Sibling reached through a channel
- **WHEN** a module asks its agent for `documents` over their channel, and the agent adds it and passes its endpoint of the channel to it
- **THEN** the new module is the agent's child, the requester exchanges messages with it through that endpoint, and the requester holds no handle on it (no `/run/rhizo/cell/` entry)

### Requirement: Delegated module policies
An add request MAY delegate a module policy to the module: entries each
within one of the delegator's (version prefix at least as long, caps no
higher, `ask` kept, `egress = "granted"` only where the delegator's has
it) and a budget slice carved from what is left of the delegator's
module budget. The module's own adds SHALL then make its children under
the same rules, the tree depth limit and the approver rules.

#### Scenario: Grandchild within the slice
- **WHEN** an agent adds `coder` delegating entries `python` and `numpy` with a budget of two children and 512 MiB, and `coder` adds `python`, `numpy`, then a third module
- **THEN** `python` and `numpy` run as children of `coder`, the third is refused with `EDQUOT`, and the agent's budget shows the whole slice taken

### Requirement: Delegation never exceeds the delegator
The kernel SHALL refuse, making nothing, a delegation naming a module
absent from the delegator's policy or a looser entry (`EACCES`), a budget
over what is left of the delegator's (`EDQUOT`), or `egress = "granted"`
the delegator lacks (`EACCES`). Each delegation SHALL be an audit record
and SHALL show in `rhizo ps --tree`.

#### Scenario: Delegations past the delegator
- **WHEN** an agent with egress `model` and 512 MiB of module budget left delegates an entry for `requests` it lacks, a 1 GiB slice, and `egress = "granted"` on an entry whose own lacks it
- **THEN** each add is refused with its reason, no cell is made, and the agent's budget is unchanged

#### Scenario: Delegated module asks past its egress
- **WHEN** a delegated module with egress `none` adds a module whose manifest requests egress `model`
- **THEN** the add is refused and no grandchild is made

#### Scenario: Delegation is visible
- **WHEN** an agent delegates a policy to a module
- **THEN** the audit log records the delegated entries and budget, and `rhizo ps --tree` shows them on the module

### Requirement: A module never widens egress
A module child's egress SHALL be the intersection of what its manifest
requests, what its entry grants, and its parent's egress. Adding a module
SHALL grant no network access the cell's tree does not already allow.

#### Scenario: requests without internet
- **WHEN** an agent with egress `model` adds `requests` (approved) and the module connects to an index and to the model endpoint
- **THEN** the first fails with `EACCES` and the second succeeds

### Requirement: Approval of sensitive modules
An add SHALL wait for the approver when its entry asks for it or the
child would get egress its entry does not grant. The approver SHALL be
the parent, through an `approvals` channel the kernel gives it, or the
host; a cell SHALL have at most one pending request, refused after its
deadline, on a suspend, or once the cell is no longer a child of the
parent it waits for. Each answer SHALL be an audit record.

#### Scenario: Approve, deny, time out
- **WHEN** three adds needing approval are answered by approve, by deny, and not at all
- **THEN** the first makes the child, the second and third are refused, the third after its deadline

#### Scenario: The requester left its parent
- **WHEN** a parent promotes its child while an add of the child waits for the parent
- **THEN** the add fails with `ECANCELED` and makes no child

### Requirement: The operator approves for roots
For a root cell, every add that needs approval, or would give the child
any egress, SHALL wait for the operator (the host), whatever its policy
says: no entry and no approver setting SHALL make it automatic.

#### Scenario: Root agent asks for requests
- **WHEN** a root agent whose policy marks `requests` with `egress = "granted"` and names itself as approver adds `requests`
- **THEN** the request waits until the operator runs `rhizo approve`, and the audit log records the operator's answer

### Requirement: Signed module files
A module file SHALL be its contents, a snapshot file or the lockfile and
wheels of a build, followed by a canonical manifest (name, version,
architecture, base digest, interface, entry, requested egress, minimum
limits, lockfile and tree digests, builder), signed in the minisign format
(Ed25519 over BLAKE2b-512). Only the host SHALL hold keys; no cell and no
kernel code SHALL hold or use a secret key.

#### Scenario: Tampered module
- **WHEN** `rhizo module load` is given a module with one byte changed, one signed by an unknown key, and one whose digest is revoked
- **THEN** each is refused before any byte reaches the kernel

### Requirement: Loading modules
The host SHALL load a module only after checking its signature against a
trusted key, the revocation list and, for a delta file, that its base is
loaded with the digest its manifest names. The kernel SHALL validate the
bytes as any snapshot and keep the template in its module table. An
unsigned module SHALL match only entries that allow unsigned modules.

#### Scenario: Delta without its base
- **WHEN** a `python+numpy` delta file is loaded before `python`
- **THEN** it is refused, and once `python` is loaded it loads and shares its base's frames

### Requirement: Builder cell
New catalogue modules SHALL come only from a builder cell: a root of its
own domain with no handle from any agent, whose egress is the host's
package-index rule set, installing from a lockfile with pinned versions
and hashes. The host SHALL record its installed tree's digest and end it
before any package is imported, and sign the module only after the operator
approves it. A builder SHALL install wheels only: a lockfile naming a source
distribution SHALL fail the build, naming the project.

#### Scenario: Builder confined
- **WHEN** a builder installs from a lockfile and also connects to the model endpoint and to another address
- **THEN** both connections fail with `EACCES`, and a wheel whose hash differs from the lockfile fails the build

### Requirement: An agent asks for a new module
A cell SHALL ask the operator for a module by sending a lockfile on its
kernel endpoint, with the `modules` right. The kernel SHALL reply its
number, count its bytes against the cell's memory, audit it, and keep it
until the host takes it with `rhizo module request`. The lockfile SHALL
NOT start a build: only the operator builds from it.

#### Scenario: Lockfile to the operator
- **WHEN** an agent sends a lockfile, and `rhizo module request` runs
- **THEN** it shows the lockfile, the audit log records it, and the agent may then ask again

### Requirement: Lockfile request bounds
A cell SHALL have at most one lockfile kept (`EBUSY`). An empty lockfile
SHALL be refused with `EINVAL` and one past 16 KiB with `EMSGSIZE`. A
kept lockfile SHALL be dropped when its cell ends or is suspended.

#### Scenario: Refused lockfiles
- **WHEN** an agent sends a lockfile and another at once, an empty one, and one of 16 KiB and a byte
- **THEN** only the first is kept, and the others are refused with `EBUSY`, `EINVAL` and `EMSGSIZE`

### Requirement: Reproducible module trees
Two builds from the same lockfile SHALL give the same installed tree digest,
and `rhizo module build --twice` SHALL refuse to go on when they differ. The
host SHALL compute the digest from the builder's saved files, never from what
the builder printed. Before it writes a module, `rhizo module build` SHALL
load it once: a load that fails, gives another tree or whose import changes
any file SHALL fail the build, naming the files.

#### Scenario: Two builds
- **WHEN** a module is built twice from one lockfile
- **THEN** both tree digests are equal and the manifest records it

#### Scenario: A package that changes files when imported
- **WHEN** a module is built from a package whose import changes a file, its size the same
- **THEN** the build fails naming that file, and no module is written

#### Scenario: A manifest naming another tree
- **WHEN** a module file whose manifest names another tree digest than its wheels give is loaded
- **THEN** the load fails before any package is imported, and the module is not in the table

### Requirement: Packages installed by an agent stay private
Packages a cell installs itself SHALL stay in its own files: copied only
into its forks, gone when its tree ends, and never loaded into the module
table.

#### Scenario: pip inside an agent
- **WHEN** an agent whose egress allows the index runs `pip install` and its sibling and a cell of another domain look for the package
- **THEN** neither finds it, and nothing of it remains after the agent's tree ends

### Requirement: Signing keys
Secret keys SHALL stay outside cells, the kernel and builders: in a
passphrase-encrypted file of the operator or behind a signing command.
Trusted public keys SHALL carry a purpose and a validity, and `rhizo`
SHALL refuse a trust directory or file that others can write, and a
signature made outside its key's validity.

#### Scenario: Rotation
- **WHEN** a module key is rotated with a grace period of 30 days
- **THEN** modules re-signed by the new key load, and those signed only by the old key load until the grace period ends and not after

### Requirement: Signed revocation list
Revoked keys and module digests SHALL be listed in a file signed by a
revocation key, with a sequence number; `rhizo` SHALL refuse a list with
a bad signature or a lower sequence number than the last it saw, and
SHALL report loaded modules the list revokes.

#### Scenario: Rollback refused
- **WHEN** an older revocation list replaces the current one
- **THEN** `rhizo module load` refuses to run until the current list is back

### Requirement: Package proxy
`rhizo proxy` SHALL serve a builder only the projects, versions and files
the build's lockfile names, fetched from the configured index over
verified TLS, each checked against its pinned SHA-256 before any byte is
served; requests without a live build token SHALL get `403`. It SHALL
listen only where the guest reaches the host and log every request, up to
the limits of "Package proxy limits".

#### Scenario: Off-list and tampered files
- **WHEN** a builder asks the proxy for a project outside its lockfile, and upstream serves a pinned file with other bytes
- **THEN** the first gets `404`, the second `502` with no byte served, the build fails, and both are in the proxy's log

### Requirement: Only builders reach the proxy
The proxy's address SHALL stay in every cell's deny floor except for
builder cells, so no agent can reach it.

#### Scenario: Agent tries the proxy
- **WHEN** an agent with egress `full` connects to the proxy's address
- **THEN** it receives `EACCES` and the denial is audited

### Requirement: An approval is of the module shown
An approval SHALL hold only for the module as loaded when the approver was
shown it: an add that would by then get another version, or the same
version loaded again, SHALL be refused with `ESTALE`, and make no child.

#### Scenario: The module changed meanwhile
- **WHEN** an add waits for approval of a module, a newer version of it that the policy allows is loaded, and the approver approves
- **THEN** the add fails with `ESTALE` and makes no child, and the cell's next add waits for approval of the newer version

#### Scenario: The same version loaded again
- **WHEN** an add waits for approval of a module, that version is unloaded and loaded again, and the approver approves
- **THEN** the add fails with `ESTALE` and makes no child

### Requirement: The operator approves for delegated policies
An add that a delegated module policy has wait SHALL be answered by the
operator, whatever approver the delegation names: no cell SHALL approve an
add under a policy a cell gave. A delegation naming the parent as approver
SHALL be refused where the delegator's policy names the host.

#### Scenario: The delegator approves nothing
- **WHEN** a cell whose policy marks `python` with `ask` adds a module delegating it that entry with itself as approver, and the module adds `python`
- **THEN** the add waits for the operator, the delegator's own answer to it is refused, and the operator's approval makes the module

### Requirement: Package proxy limits
A request to the package proxy SHALL end by one deadline, which covers every
redirect, retry and the reply, and which never passes its build's. The end of
a build SHALL stop its requests, and a build that outlived its time SHALL
fail. At most one request SHALL go upstream at a time. A build's requests,
the logged requests that name no live build, and the text a client or the
index puts in a log line SHALL each have a limit; past its own, a build SHALL
be answered `503`.

#### Scenario: Silent index
- **WHEN** four requests of a build wait for an index that never answers
- **THEN** all end by their deadline, after one connection to the index

#### Scenario: Flood of refused requests
- **WHEN** a client without a live token sends requests with long paths without end
- **THEN** the log stops growing, saying that no more are logged, and lines of builds are still written

#### Scenario: Slow file
- **WHEN** the proxy takes longer than a minute to bring a pinned file
- **THEN** the builder waits for it and installs it

### Requirement: Builds end
`rhizo module build` SHALL end a builder that has not finished within the
build's time, or that prints a line longer than 64 KiB, and write no module.

#### Scenario: Silent builder
- **WHEN** a builder prints nothing until the build's time has passed
- **THEN** the build fails saying so, and no builder is left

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

### Requirement: The package proxy is confined
The package proxy SHALL run in a process of its own that, before it reads
from a builder or an index, gives up opening any file but its cache's, every
other program and process, its terminal, and every way to open a connection.
It SHALL NOT hold or be able to open the control socket, the audit log or the
operator's keys, nor be able to leave a process behind, and SHALL end when the
process that started it ends or the build does.

#### Scenario: The proxy tries what it does not need
- **WHEN** code inside the proxy's process opens the operator's home, makes a file there readable to others, connects to the control socket or to another host, sends a datagram, signals its parent, starts a program or copies itself into another process
- **THEN** each is refused, and serving a pinned file still works

#### Scenario: The process that started it is killed
- **WHEN** `rhizo module build` is killed while its proxy serves a file
- **THEN** the proxy's process ends too

### Requirement: Hosts that cannot confine the proxy's files
On a host that cannot keep the package proxy from the operator's files a
build SHALL fail, unless the operator accepts that with an option named for
it. The rest of the confinement SHALL hold even then, and the output and the
audit log SHALL say that the option was given.

#### Scenario: A host without the file rules
- **WHEN** `rhizo module build` runs on a kernel without the file rules it needs
- **THEN** it fails before the builder starts, naming what is missing and the option that accepts it

### Requirement: Connections of the package proxy
Every connection of the package proxy to the outside SHALL be opened by its
parent process, to the configured index or file host only, and bounded in
number and in time. The proxy SHALL name which of the two it wants, never a
host, a port or an address.

#### Scenario: A proxy that asks for more
- **WHEN** the proxy's process asks for something other than the two hosts, or for more connections than a build may open
- **THEN** no connection is opened and the build fails

### Requirement: Module files of wheels
A module file made by `rhizo module build` SHALL hold the lockfile, the one
wheel of each of its pins and the manifest, and no memory or file of any
cell. Its bytes SHALL depend only on them, so two hosts that build the same
module get the same digest. Every command that reads one SHALL refuse it
unless each wheel's hash is among its pin's and nothing is left over.

#### Scenario: Wheel that is not the pinned one
- **WHEN** a module file has one wheel changed, one missing or one more than its lockfile pins
- **THEN** `rhizo module load`, `review` and `approve` refuse it, and no byte of it reaches the kernel

#### Scenario: Two hosts
- **WHEN** a module is built twice, in two VMs, from one lockfile
- **THEN** the two files are equal

### Requirement: Load makes a module's memory
Loading a module of wheels SHALL start the VM's own interpreter in a root
cell with no network, handle or channel, unpack and compile the wheels there,
and import the packages its manifest names, within a deadline and the memory
a cell without a limit may take. It SHALL freeze and enter that cell in the module table only if the
installed tree has the digest the manifest names. A load that runs out of
time SHALL name the option that gives it more.

#### Scenario: Import that leaves memory its files do not explain
- **WHEN** a package patches one of its functions at random when imported
- **THEN** nothing of the build's import is in the module file, and each load runs the import again

#### Scenario: Load that fails
- **WHEN** the import at a load ends its cell, never ends, or takes more memory than it may
- **THEN** the load fails naming the reason, the module is not in the table and no cell of it is left

#### Scenario: Another interpreter
- **WHEN** a module is loaded in a VM whose interpreter compiles its sources to other bytes
- **THEN** the load fails naming both interpreters' versions, before any package is imported

### Requirement: An install speaks for itself
From its start to the installed tree's digest, neither a builder's install nor
a load's SHALL print anything a wheel chose, except in the one escaped line of
an error that ends it. A cell that ends before it is warm SHALL be a failed
load, whatever it printed.

#### Scenario: Wheel that forges a line
- **WHEN** a wheel has a file whose name holds line breaks and a line `ready`, `warm` or `tree` with a digest, or whose source makes the compiler warn
- **THEN** a build and a load of the first fail naming the file on one line, the second prints nothing of the source, and neither takes a line from the wheel for the script's

### Requirement: Modules that hold memory say so
A module file that holds a snapshot SHALL load as before, and `rhizo module
review` SHALL say that its memory is taken on its signer's word.

#### Scenario: Module built before
- **WHEN** a module file built before this change is reviewed and loaded
- **THEN** the review says that its memory is taken on trust, and it loads

### Requirement: Modules that could not run
The kernel SHALL refuse to add a module whose cell would get no memory
(`ENOMEM`), no CPU time (`ETIME`) or no socket for its channel
(`ENOBUFS`), its least limits counted. A module of files alone makes no
cell and SHALL NOT be refused for that.

#### Scenario: Nothing to run on
- **WHEN** an agent adds a module without least limits and asks for no memory, no CPU time or no sockets
- **THEN** each add is refused with the error of what is missing, and no cell is made

### Requirement: Built modules can be added as they are
`rhizo module build` SHALL write in the module's manifest least limits in
which its cell can serve its interface, so that an agent that asks for no
limits gets an answer. A manifest SHALL be able to say that a module needs
CPU time without a limit.

#### Scenario: No limits asked for
- **WHEN** an agent adds a module made by `rhizo module build` and asks for no limits
- **THEN** the module answers its first request

### Requirement: Time for a review's install
`rhizo module review --files` SHALL install a module's wheels within 60 s, or
within the time `--deadline` gives. One that runs out of time SHALL fail
naming that option and leave no cell.

#### Scenario: Install that takes too long
- **WHEN** an operator reviews a module of wheels with `--files` and a deadline shorter than its install
- **THEN** the review fails naming `--deadline`, and no cell of it is left

### Requirement: Packages nobody asked to import do not run
From its start until it is frozen, the cell of a load SHALL run no code of a
package unless the manifest's `warm_up` names packages to import.

#### Scenario: Built without an import
- **WHEN** a package whose import changes its files is built without `--import`
- **THEN** the build writes the module with the files the wheels hold
