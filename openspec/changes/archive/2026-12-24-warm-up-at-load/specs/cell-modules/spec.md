## ADDED Requirements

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

## MODIFIED Requirements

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
