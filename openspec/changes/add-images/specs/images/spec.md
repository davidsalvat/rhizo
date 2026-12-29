# images

## ADDED Requirements

### Requirement: A program from an image
`rhizo run --image IMAGE [-- command...]` SHALL start a cell whose files are
the image's, whose program, arguments, environment and working directory are
the image's configuration, and whose command the caller's replaces when one
is given, as Docker does. The image's `ENTRYPOINT` SHALL stay before the
command unless `--entrypoint` replaces it. A program that starts with `#!`
SHALL be started through its interpreter.

#### Scenario: A Python image
- **WHEN** a user runs `rhizo run --image python.tar -- python3 -c 'import ssl, sqlite3; print(6 * 7)'` with a saved `python:3.13-slim`
- **THEN** it prints 42 and exits 0

#### Scenario: Another architecture
- **WHEN** the image has no variant for the kernel's architecture
- **THEN** it is refused, naming the architectures the image has

### Requirement: What a cell gets of its image
The cell SHALL get the image's environment with that of the command line over
it, a `PATH`, a `HOME` and a `HOSTNAME` if neither has one, and nothing of the
host's environment. Its `/etc/hosts`, `/etc/hostname` and `/etc/resolv.conf`
SHALL be the host's own making, the last with the addresses `--dns` gives and
no other. It SHALL run as user 0 and have no input.

#### Scenario: A variable of the host
- **WHEN** `rhizo run --image` is started with `AWS_SECRET_ACCESS_KEY` in its environment, and the cell prints its own
- **THEN** the variable is not there

#### Scenario: Name servers of the host
- **WHEN** an image runs without `--dns`
- **THEN** its `/etc/resolv.conf` names no server, whatever the image's or the host's does

### Requirement: The kernel's directory is the kernel's
`/run/rhizo` of an image's cell SHALL hold what the kernel puts there for any
new cell and nothing of the image. An image where `/run` is not a directory,
or where the layers, the working directory or the files of the command line
make a `/run/rhizo`, by any path, SHALL be refused, and no cell started. One
that has not run before SHALL be refused before anything is sent to the
kernel.

#### Scenario: A link in its place
- **WHEN** an image has `/run` as a link to `/opt`, and a file `/opt/rhizo/kernel`
- **THEN** it is refused, saying that `/run` is no directory, and no template is made

#### Scenario: Through a link
- **WHEN** an image has `/var/run` as a link to `/run`, and the working directory `/var/run/rhizo/chan`
- **THEN** it is refused, saying that `/run/rhizo` is the kernel's, and no template is made

### Requirement: Layers are merged in memory
The host SHALL build the image's files from its layers in memory and SHALL
NOT write a path of an image to its own file system. A later layer's entry
SHALL replace an earlier one's at the same path, a whiteout SHALL remove
what earlier layers left there and nothing of its own layer, and an opaque
whiteout everything earlier layers left in its directory.

#### Scenario: A whiteout
- **WHEN** a layer holds `etc/.wh.motd` and an earlier one `etc/motd`
- **THEN** the cell finds no `/etc/motd` and no name that starts with `.wh.`

### Requirement: Hostile layers are refused
The host SHALL refuse a whole image, naming the layer and the entry and
starting nothing, when a layer has a path with a `..` part, an entry below
something that is not a directory, a hard link to a file that does not
exist, a device node, or an entry whose data ends early, or when a layer or
the configuration does not have the digest its manifest gives.

#### Scenario: Climbing out
- **WHEN** a layer holds `../../root/.ssh/authorized_keys`
- **THEN** the image is refused and no file of the host changes

#### Scenario: Through a link
- **WHEN** a layer makes `a` a link to `/etc` and a later entry is `a/passwd`
- **THEN** the image is refused, as `a` is not a directory

### Requirement: Images are bounded
The host SHALL refuse an image that passes the limits on files, on file
data, on the bytes read from a layer, or on the length of a path or a link.
It SHALL stop reading at the limit, whatever sizes the archive states.

#### Scenario: A decompression bomb
- **WHEN** a layer of 1 MB decompresses to 100 GB
- **THEN** the image is refused once the limit is passed, with the host's memory bounded by that limit

### Requirement: An image is pinned by its digest
A name with a tag SHALL be resolved to a manifest digest once and used by
that digest from then on. A tag that names another digest later SHALL NOT
change what runs until the operator asks for it with `rhizo image pull`,
which SHALL show both. Every start SHALL record in the audit log the digest and
the network, views and limits given on the command line.

#### Scenario: A tag that moved
- **WHEN** the registry's `python:3.13-slim` changes after a first run
- **THEN** `rhizo run --image python:3.13-slim` starts the pinned one

### Requirement: What was approved is what runs
The host SHALL use for a cell the same bytes it showed the operator: read
again, a layer or the configuration SHALL have the digest shown. The answer
SHALL be kept for that digest and architecture only, readable and writable by
its owner only.

#### Scenario: Another image at the same path
- **WHEN** an image was approved and run, and its file is then replaced by another image
- **THEN** the next run asks about the new one, and does not start it under the old answer

#### Scenario: A file that changes between two readings
- **WHEN** the image's file is replaced while the operator is asked
- **THEN** nothing starts from the new bytes

### Requirement: The operator sees what an image asks for
Before an image not used before starts, `rhizo` SHALL show its digest, its
layers and their sizes, its command, its working directory, its
environment, and what of its configuration it does not honor (user, ports,
volumes, health check), with every character that could steer a terminal
made visible. An image SHALL NOT give its cell any network, view, handle,
limit or other right: only the options of `run` do.

#### Scenario: An image that exposes a port
- **WHEN** an image has `EXPOSE 80` and `USER app` and runs without `--egress`
- **THEN** both are shown as not honored, and its cell reaches no network

### Requirement: The operator sees what an image is given and takes
Beside what the image asks for, `rhizo` SHALL show the network, views and
limits the command line gives, and say that the answer covers the image and
not them. There, and again when it loads the image, it SHALL say how much of
the VM's memory the image takes while it is loaded, beside what a cell's
memory limit lets it use.

#### Scenario: An image larger than the limit
- **WHEN** an image of 120 MiB runs with `--mem 64M`
- **THEN** `rhizo` says that it takes 120 MiB of the VM beside those 64 MiB, and the cell starts

### Requirement: An image stays loaded
The first start of an image SHALL leave it loaded, and later ones SHALL start
their cell from its files without sending it again. The kernel SHALL find it
by the digest the host computed, SHALL hold a digest once, and SHALL refuse a
scoped client both loading an image and starting a cell of one. `rhizo` SHALL
say at the first start that it stays and how to end it, SHALL show it with its
digest and size, and SHALL name it when memory runs short.

#### Scenario: Two first runs at once
- **WHEN** two `rhizo run` of one image start together in a VM without it
- **THEN** both cells run, and one image is loaded

#### Scenario: After a kill
- **WHEN** the operator ends the image while a cell of it runs, and runs it again
- **THEN** the cell goes on, and the image is loaded again

### Requirement: Runs of one image are apart
A cell of an image SHALL have its own random bytes, arguments, environment and
files, and SHALL find nothing of another run in its memory or files. What it
shares with cells of other domains SHALL be the image's own files, of which
none SHALL have a page mapped in common; whether a write to them copies SHALL
NOT depend on another cell.

#### Scenario: A secret of the run before
- **WHEN** a run gets a secret as an argument, in `--env` and in `--file` and writes one over a file of the image, and another run of that image follows
- **THEN** none of the four is in the second cell's memory or files

### Requirement: An image runs once somebody let it
Without a terminal to ask at, an image SHALL start only with `--yes` or an
answer kept.
The audit record of a start SHALL say which of the three let it start, and
SHALL hold no value of the environment.

#### Scenario: Nobody to ask
- **WHEN** a script runs an image not used before, without `--yes`
- **THEN** `rhizo` shows it, starts nothing and names `--yes`

### Requirement: Registry credentials stay on the host
The host SHALL reach a registry over verified TLS only, SHALL send a
credential only to the registry it was given for and that registry's token
service, never to a host it is redirected to, and SHALL NOT put one in a
cell, a template, a snapshot, a log line or an error message.

#### Scenario: Redirected to a file host
- **WHEN** the registry redirects a layer's download to another host
- **THEN** the request made there has no `Authorization` header, and the bytes are used only if they have the layer's digest
