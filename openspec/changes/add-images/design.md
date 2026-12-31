# Design

## Measured

Images for amd64 from Docker Hub, December 2026:

| | `debian:stable-slim` | `python:3.13-slim` | `node:22-slim` |
|---|---|---|---|
| Compressed | 29.9 MB | 43.1 MB | 80.0 MB |
| Files / directories | 2,681 / 416 | 4,445 / 685 | 5,770 / 1,007 |
| Symbolic / hard links | 176 / 1 | 501 / 1 | 514 / 2 |
| File data in 4 KiB blocks | 82.2 MiB | 120.2 MiB | 227.2 MiB |
| Names, counted for the cell | 1.3 MB | 2.1 MB | 2.5 MB |
| Largest file | | | 118 MiB (`node`) |
| Data if links were copies | 198.5 MiB | 250.0 MiB | 471.9 MiB |

The Alpine images are smaller: `python:3.13-alpine` has 3,355 entries and
48.3 MiB, `redis:8-alpine` 1,184 and 123.8 MiB, `node:22-alpine` 3,586 and
166.6 MiB. The first two have 254 hard links each, all time zones of at most
4 KiB. None of the six has a device node or an extended attribute; `redis` has
one whiteout. All layers of thirteen images looked at are gzip. `node`,
`redis`, `nginx` and `postgres` start through a shell script.

A kernel with `INODES_MAX` raised and links replaced by second names of the
same file (a probe, not this change), x86_64 without KVM:

| | |
|---|---|
| Merging the layers, building the snapshot | 1.5 to 4.3 s in Python, 1.6 to 4.0 s |
| `rhizo load --template`, 126.6 MB of `python` | 8.7 s, 14 MiB/s |
| Kernel memory the loaded template takes | 122.8 MiB for 120.2 MiB of data |
| A copy (`Fs`) of `debian` / `python` / `node` | 50 ns each |
| The first change in a copy | 19 / 31 / 41 us |
| Smallest VM that loads `python` | 288 MiB; 256 MiB, the default, is refused |

**Programs run from the images' files**, 42 commands, each with an empty
environment. A start took 0.8 to 5 ms of the kernel's time for most, and up to
200 ms for some programs' first one.

| | |
|---|---|
| Work, `debian` | `ls`, `cat`, `date`, `id`, `env`, `uname`, `stat`, `du`, `head`, `sha256sum`, `sort`, `mktemp`, `cp`, `chmod`, `sleep`, `whoami`, `nproc`, `grep`, `sed`, `awk`, `bash` with builtins only, `tar --version`, `apt-get --version` |
| Work, `python` | imports of `ssl`, `sqlite3`, `ctypes`, `asyncio`, `lzma` and more; threads; temporary files; `pip --version` |
| No processes | `sh -c 'a \| b'`, `dpkg -l`, `subprocess` |
| No `symlink`, `utimensat`, `fchdir` | `ln -s`, `touch`, `find` (prints all, then exits 1) |
| No `/dev/null` | `perl -e` |
| No `/proc` | `df` |
| No file locks | `sqlite3` on a file: `disk I/O error`. In memory, or opened with `nolock=1`, it works |
| Links are second names in the probe | `readlink /bin` |
| Not settled by this run | `venv` (the probe gives no `PATH`), a name looked up on the network (run without an egress policy) |

Calls the kernel reported as missing and programs went on without: `statfs`,
`fstatfs`, `getgroups`, `lgetxattr`, `llistxattr`, `copy_file_range`,
`mincore`, `mremap`, `getpgrp`.

## D1. The host makes a template; the kernel runs a cell

The host reads the image, builds its tree with `rhizo-fs`, starts the program
in it with `rhizo_abi::exec` against memory of its own, captures that cell
before its first instruction and exports it: a snapshot file as `rhizo save`
writes. `load --template` and `fork` do the rest, as they are today. The
kernel checks the file as any other hostile snapshot, so a mistake in this
code is no new way into it.

**The host keeps no file of it, and no template stays loaded.** Each `run`
reads the image again and ends the template once its cell is there. A kept
file would save the reading of the layers, 0.7 s of `python:3.13-slim` in a
release build; the load that remains takes about 3 s in a VM without KVM (not
measured with it yet). It would cost 124 MiB of disk for each command of each
image, or that much of the VM. And it is what would run the second time: it
would need a check of its own, hold the values of `--env` on disk, and give
every later cell the same `AT_RANDOM`. D7 replaces it anyway.

The command line is in the snapshot's stack, so another command is another
load of the whole image. For `python -c ...` that is wrong, and D7 mends it.
It comes later because it needs a protocol version, and this does not.

### From the tree to a template

All of this is `rhizo`'s, before a byte is sent, and an error in any step
refuses the image.

1. **Files.** The tree goes into an empty `rhizo_fs::Fs`: directories, files,
   links. A hard link is a copy (D2). `Fs` has the kernel's own bounds and
   refuses what passes them.
2. **`/etc/hosts`, `/etc/hostname`, `/etc/resolv.conf`** replace the image's,
   a link at that name removed and not followed. `hosts` has `localhost` and
   the name `rhizo`, which `uname` gives too. `resolv.conf` has the addresses
   of `--dns <address>` and is empty without: a resolver is a way out in
   names, so it is asked for, and `--dns` opens nothing in the egress policy.
   It takes addresses only. If the policy given does not let the cell reach
   port 53 of one by UDP, `rhizo` says so in one line and goes on.
   `--file` writes come after these.
3. **The working directory** is made if missing, as Docker does, `/` without
   one.
4. **The command.** The image's `ENTRYPOINT`, then the caller's words or else
   the image's `CMD`; `--entrypoint` replaces the first and drops `CMD`. A
   name without `/` is looked up in the `PATH` of the cell's environment, in
   the tree and through its links. Without modes, the first file of that name
   is the one. A file that starts with `#!` starts its interpreter, read by
   the function `execve` uses; a script of a shell is refused (D8).
5. **`/run/rhizo`** is made with `Fs::rhizo_dir`, as the kernel does for a new
   cell. A loaded file brings its own, and the kernel makes none for it, so
   without this step the cell would have none, or the image's. The layers
   cannot bring one (D4). Where `/run` is a link or a file, `rhizo_dir` fails
   and the image is refused: a link would lead programs that ask
   `/run/rhizo/kernel` to a file the image chose. The step comes last, and
   **`/run/rhizo` must not exist when it starts**, or the image is refused:
   `rhizo_dir` takes over a directory it finds, with the names in it. The
   working directory and `--file` could have made one, also through a link,
   as `/var/run/rhizo/chan` does with the usual `/var/run` to `/run`.
6. **The program.** `rhizo_abi::exec`, as the kernel's `spawn_file`, in a flat
   memory of at most 512 MiB; past it, the program is too large. Then
   `Snapshot::capture` and `export`. No code of the image runs on the host: its
   ELF headers are read, by the reader that takes them from cells.

**Hostile headers on the host.** Of the crates this runs, `rhizo-abi`,
`rhizo-fs`, `rhizo-snapshot` and `rhizo-net` have no `unsafe`. That of
`rhizo-cell` swaps the threads of a cell, and there is one; that of `rhizo-mm`
is the kernel's heap and the counts of its frames, which `rhizo` does not use.
Left are the bounded reads of `rhizo_hal::index`, sound by the check against
the slice's length in the same function, whoever calls. The flat memory is a
`Vec` behind checked slices, without `unsafe`: an address past its end would
stop `rhizo`, not read or write elsewhere. A fuzz test changes bytes of a
program: a snapshot that decodes, or an error, never a panic.

**Architectures.** The part of the image for the kernel's architecture is
taken, and an image without one is refused, naming those it has. `rhizo` on one
architecture and its kernel on another: refused in one line.

**Failures halfway.** From the load until the copy runs, the template is one of
the command's unfinished cells, as a module's (`Unfinished`): any error, and
`SIGINT`, `SIGTERM` or `SIGHUP`, end it before `rhizo` exits. A signal during
the load waits for the kernel's answer, which gives the number to end. A
transfer that breaks makes no template. `SIGKILL` leaves it, as it leaves a
module's: `rhizo ps` lists it, and `rhizo kill` or `down` ends it. Only the
kernel's own command of phase 3, which needs no template between two requests,
closes that.

### What crosses, and what the kernel checks

One snapshot file, by `load --template`, and then `fork` with the placement of
the command line. There is no request for images and no new trust: the kernel
does not know that the file is of an image, and does what it does with a
file from anyone.

| In the file | Checked by the kernel, again |
|---|---|
| Header, machine, checksum | the format, this architecture |
| Pages | in the cell's half, in order, no two over one another, never writable and executable |
| Registers, heap and mapping bounds | addresses of the cell's half, and none with which entering the cell faults in the kernel |
| Files | `Fs::decode`: every bound of D3, links with a target of 1 to 4,095 bytes, every file with as many names as it says and every directory with one |
| Sockets, handles, volumes | there are none. A handle in a file is only a label until the host binds it, and this road binds none |
| Place in the tree, limits, egress | not from the file: the placement of `fork` says them |

### What the cell gets

| | |
|---|---|
| Environment | the image's `ENV`, then `--env` over it. `PATH` as Docker's default if neither has one, `HOME=/root` and `HOSTNAME=rhizo` likewise. Nothing of the host's environment. Of a name given twice, the last value, once. An entry without `=` or without a name, or with a zero byte, refuses the image |
| User | user 0, whatever `USER` says; shown as not kept (D5). The files are its own, as in every cell |
| Ports | none from `EXPOSE`; shown as not kept. `--publish` opens one, as for any cell |
| Volumes, health check, stop signal | none; shown as not kept |
| Network, memory, CPU, place in the tree | the options of `run`, with their defaults: no egress |
| Input | none: end of file, as in `run` today |
| `--volume`, `--accel`, `--modules`, `--builder`, `--cpu-profile` | refused with `--image`: `fork` takes none of them. Phase 3 starts a cell with `run`, which does |

**Random bytes.** `AT_RANDOM`, which seeds a program's stack canary, comes from
the host's generator when the file is made, so the cells of one file have the
same, as the copies of any template do. A program in one of them thereby
knows the canary of another. `getrandom` is the kernel's and differs in each.
Phase 3 starts every cell anew and ends this. **Phase 4, which takes anyone's
image by name, does not open before that.** The addresses of the program, its
stack and its mappings are the same too, and stay so: Rhizo gives every cell
the same ones and has no address-space randomization.

In task 2.3 the template goes once its copy runs; keeping it, and its file, comes
with the operator's answer (task 2.4).

Alternatives:

- *Let the kernel make `/run/rhizo` in files it loads.* It would change what
  every loaded file means, for something the host can do and must check
  anyway.
- *The kernel reads layers.* gzip, tar and JSON from strangers in the kernel.
  Never.
- *A builder cell unpacks them.* The isolation is right, and it needs tar and
  gzip programs in a cell, the layers sent in, and `..` and link rules decided
  by those programs. Worth another look with `add-cell-processes`.
- *Send the files with `run`.* A frame holds 1 MiB (`MAX_PAYLOAD`).

## D2. Symbolic links are real

`Node::Link(target)` in `rhizo-fs`. Before an operation, the links on its
path are replaced by their targets, one after the other as the walk meets
them (`Tables::plain`), under the same hold as the operation. `..` after a
link goes up from where the link led: the walk goes from directory to
directory, and no text is cleaned up. What follows sees a path without links,
so every rule on paths (kept directories, mounts, views) is applied to the
place reached. A cell without links pays one comparison: whether its links'
targets take any bytes. One with links walks each path twice; if that shows
in 1.5, or with an image's files, the two walks become one.
`cell.fork_with_files_insns` and the file calls' counts must not rise; if they
do, the phase stops there.

**A bound on what is followed.** 40 links of 4,095 bytes each would make one
path cost 160 KB of walking and of memory. At most 16 KiB of targets are
followed for one path (`ENAMETOOLONG`). Linux has no such bound, and no
ordinary path comes near it. The path of a directory is at most 4,096
bytes, as `getcwd` gives it, also where a link leads up to it out of a
directory the cell shares.

**A link that changes while it is followed.** In a live view or a volume the
writer can replace a link between two looks of a reader. A walk is done under
one hold of the tree's lock, and each step decides on what that step has just
read: there is no check first and use after. `O_NOFOLLOW` is decided in the
same step that finds the last name, not by a look before. No walk lets the
lock go half way: only a volume on disk waits, and its format holds no link,
so making one there is refused (`EPERM`).

**`/run/rhizo`.** A cell's own link may point into it, as any path of its own
may: it gives the cell nothing it could not open by name. A link in a view
cannot, as it is absolute or stays in the view. An image that brings entries
under `/run/rhizo` is refused: the kernel keeps that directory.

A link in a view: an absolute one is `EXDEV`. Followed from the receiver's
root, as Linux does with a bind mount, a cell with a writable view could
make another open a file of its own choosing in the other's tree.

**For the cell that shares the directory** the links in it lead where they did
before, out of it too, as long as no other cell can write there: they are all
its own. In the Python image `/usr/lib/ssl` has four into `/etc/ssl`, which
its programs read. Once another cell can write there, by a view or as a copy
of the cell that shares it, those that lead out fail with `EXDEV` for the
owner too, whether the target exists or not: never with the error of a
missing file.

**The limit of that.** The volume knows that another cell could write there,
not which links that cell made or moved. So the refusal holds for every link
that leads out, the owner's own too, and stays when the view is revoked, as
the links stay. Knowing it needs a list of the places where the owner had its
links: a mark in each link is not enough, as another cell can rename a
directory above one, or lead to it with a link of its own that stays inside.
The list is not built, as it would serve few links that are only read: of
those in `/usr`, 6 of 143 lead out in `debian:13-slim` and 10 of 172 in
`python:3.13-slim`, all absolute, and 5 of each are programs.

**Where that mark is kept.** It is only ever added: as long as the
directory holds a link, no road takes it off. In memory it is a flag of the
volume (`Shared::written`), in a snapshot one value of the byte that says
whose the volume of a mount point is.

| Road | What keeps the mark | Test |
|---|---|---|
| The view revoked, or its other cells ended | the flag of the volume; `keep_own` copies it | `a_shared_directorys_own_links_lead_out_until_another_writes` |
| Fork, and cells made from a template | the same volume, or a copy with the same flag; a copy of the owner sets it (`is_a_copy`) | the same, and `links_of_another_stay_marked_in_a_file` |
| Suspend and resume, the view still there | the volume is mounted again as it is | `links_of_another_stay_marked_in_a_file` |
| Suspend and resume, no view to come back to | the byte; the files become a volume of the cell alone, marked (`forget_detached`) | the same |
| Saved and loaded, once or more | the same byte and `forget_detached` | `what_another_wrote_stays_marked_in_a_snapshot` |
| `--with-views` | the directory stays a marked mount point in the file (`Tables::marked`) | `links_of_another_stay_marked_in_a_file` |
| A template loaded from a file | the road of a load | the same |
| A bundle's members | each is a file of its own | `marked_views_stay_marked_in_files` |
| A diff against a base (`--since`) | its files are whole in it, never a difference: the road of a file | as a file |
| Promotion, another parent | the cell's files are not touched | none of its own |

What each road makes of the three values of the byte, for a cell that has the
directory at `/w`:

| Road | 0, another cell's | 1, its own | 2, its own, written by another |
|---|---|---|---|
| Save | 0; no files of it in the file | 1 | 2 |
| Load without its view (another kernel) | not there; the directory is empty | plain files of the cell | with a link: a volume of the cell alone, marked; without: plain files |
| Load beside its view (`--with-views`, a bundle) | mounted again, 0 | mounted again, 1 | mounted again, 2 |
| Fork | 0, for the copy too | the copy can write the source's: 2 | 2 |
| View given to write, or a second cell that writes | 0 for who gets it | becomes 2 | 2 |
| Promotion, another parent | as before it | as before it | as before it |

A marked directory in which no link is left becomes a plain one when it is
resumed without its view: there is nothing to refuse, and no other cell can
write there any more.

**A file is untrusted**, so each value is checked: the byte is 0 (another
cell's volume, whose files are not in this file), 1 (its own) or 2 (its own,
written by another). Any other is refused, and as the mark is a value of its
own, no file can give it to a directory that is not the cell's. A file that
says 1 where it was 2 gains nobody anything: who can write the file writes the
links, the other files, the memory and the registers of the cell in it too,
and needs no link to make it open `/secret`. The mark is against another cell,
which writes in the directory and never in the file.

**Programs.** A program starts only from the cell's own files, and a library is
mapped only from them, not from a directory the cell shares live, with links
or without (main has it so). To give `/usr` to read and go on running it, a
cell gives a snapshot of it: the directory stays the cell's own, its links too,
also after a fork. A marked directory stays shared in this sense for good, also
in a cell loaded from a file: no program starts from it. The way out is to
copy it to another directory, where the copy's links are the cell's own.

Alternatives:

- *The host copies what links point at.* No kernel change, and `python` goes
  from 120 to 250 MiB, at the limit of 256.
- *The host moves things* (`/lib/x` to `/usr/lib/x`, no `/lib`). The loader's
  cache names `/lib/x86_64-linux-gnu/...`, so programs do not start.
- *Second names of one file (hard links), directories included.* This is
  the probe. `readlink`, `realpath` and `lstat` would lie, and Python and npm
  call them.

**Hard links** become copies made by the host, whose bytes count in the
image's limit. In the six images that costs 0 to 3.8 MiB (one copy of `perl`
in the Debian ones, 254 of a block in Alpine's). Two names of one inode wait
for a program that needs them.

`symlink(2)` comes with the other calls (task 1.4): no image needs it to
start, but `pip`, `venv` and `npm` make links, and with it the calls are
tested by a program that makes its own. The name and the target are asked for
and counted as a new file's name is.

**A link open itself** (`O_PATH | O_NOFOLLOW`) is a description on the link's
node. A snapshot keeps it; one on a link without `O_PATH` is refused when the
file is read.

## D3. 16,384 entries

One constant. What it costs:

- A cell that uses few files pays nothing: the tables grow with use.
- The first change in a copy copies the table of entries, 8 bytes each and one
  count to raise each: 131 KB and 97 us for a full one (24 us at 4,096; on the
  host), once per copy that opens a file. Its first change of a directory
  copies that directory's entries: at most 0.3 ms more, for one that holds all
  16,383 (0.04 ms at 4,096).
  The memory for it is asked for and counted (`bound-file-copies`), so a fork
  bomb is refused, not served.
- Taking away a mounted copy of 16,183 files walks and frees them in one
  step: 1.5 ms with 1,000 descriptors open in it (0.2 ms at 4,096), of a
  10 ms slice.
- The largest a cell can make the tables is 164 KB, 66 KB today. The names
  and targets count against its memory (`NAME_COST` and their bytes).

`DATA_MAX` stays at 256 MiB. `node` fits; the full `python:3.13` image, 414.5
MB compressed, does not, and is refused with the number. Larger ones want
their files on a volume's disk, which cannot start programs yet
(`add-volumes`, out of scope).

The new bound goes in after pull requests 2 and 3 of `bound-file-copies`, which
ask for and count these larger tables also where the host copies them.

Alternatives: 8,192 (`node` leaves room for 900); 32,768, as volumes have
(no image that fits 256 MiB needed it, and the tables would be 295 KB).

## D4. One place for hostile layers

An image is a stranger's file, read on the user's machine with the user's
rights. `cli/src/image/tar.rs` finds the entries of a layer and knows nothing
of paths; `cli/src/image/layers.rs` is the only code that turns them into
paths. Its output is a tree of plain names, and nothing after it parses a
path of an image. It never touches the host's file system, so a mistake here
can give a wrong tree to a cell, never a written file on the host.

| In a layer | Decision |
|---|---|
| Leading `/`, repeated `/`, a part that is `.` | removed: names are relative to the root |
| A `..` part, a zero byte, a part over 255 bytes, a path over 4,095 or of more than 128 parts | the image is refused |
| An entry below a link or a file | refused. A link is never followed while merging: `a -> /etc` then `a/passwd` is the classic way out |
| A directory where a directory is | kept, its entries stay |
| Any other entry at a taken path | replaces it, and all below it |
| The same path twice in one layer | the last one, as `tar` does |
| `.wh.NAME`, an empty file | removes `NAME` of earlier layers, not of its own; a name that is `.`, `..` or empty is refused, as are data in it, another kind of entry and a path below it |
| `.wh..wh..opq` | removes what earlier layers left in the directory; any other `.wh..wh.` name is refused |
| A symbolic link | kept as it is, wherever it points: only the cell follows it, in its own tree. Empty or over 4,095 bytes is refused |
| A hard link | to a file already in the tree, by a path under these same rules; to anything else refused |
| Character and block devices, FIFOs elsewhere | refused, naming the entry (question 5) |
| Owner, group, mode, times, extended attributes | dropped |
| The size an entry states | read as many bytes and no more; ended early is refused |
| Sparse files | refused |
| Two paths, targets or sizes for one entry, data after a link or a directory, entries behind the archive's end | refused: two readers could see two images |
| Anything at or under `run/rhizo` | refused: the kernel keeps it |
| Anything at or under `dev` | left out, before the rows on what an entry is: nearly every image brings an empty `/dev`, and the kernel shows its own only where the files have none. `rhizo` says so in one line |

**Limits**, each checked before what it bounds is kept or gone through,
whatever a header says:

| | At most | Checked |
|---|---|---|
| Layers | 128 | before a layer is read |
| Bytes unpacked, all layers, replaced files among them | 1 GiB | at each read |
| Entries read, all layers, whiteouts among them | 65,536 | at each entry |
| Files, directories and links | 16,384 (`INODES_MAX`) | before each is added, a missing directory above it among them |
| Blocks of files | 256 MiB (`DATA_MAX`) | on the size an entry states, before its data; the memory then grows with the data that is there |
| A long name, a long target, an entry's `pax` records | 1 MiB each | on the size stated, before they are read; then a path and a target have their own bounds |
| A path | 4,095 bytes, 128 parts, 255 bytes a part | before it is looked up |
| A link's target | 1 to 4,095 bytes, no zero byte | before it is kept; never looked up on the host |
| A saved image's file | 1 GiB, 4,096 entries | as its entries are listed |
| A manifest, an index, a configuration | 4 MiB each, at most three indexes in one another | on the size the archive states, before it is read |
| Layers as they are in the file, one named twice counted twice | 1 GiB | before the first is read |

The entries read are bounded apart from the names, as a whiteout goes through
what its directory holds, but once for each layer: after that nothing of an
earlier layer is left there. The worst archives of 65,536 entries found take
0.24 s in a release build; without that rule, 12 s. The 128 parts bound how deep a walk of the tree
recurses; the deepest path of `python` and `node` has 12.

**One reading.** What is shown is what is used: the manifest, the
configuration and the layers come from one reading of the image's file, kept
open. Where a layer is read a second time, after the operator's answer, it is
hashed again and must have the digest that was shown.

**Digests** first: a layer is hashed as it comes and used only if the hash is
its manifest's; so are the configuration and the manifest itself, and the
decompressed layer against the configuration's `diff_ids`. An image from a
file says its own digests, so for it they prove that the file is whole, not
who made it.

**What names what.** `index.json` names a manifest or an index of several,
those a configuration and layers, each by digest and size. The part for the
kernel's architecture is chosen by what the index says, and the
configuration must say the same. A document that is an index and a manifest
at once is refused, as are several images in one file, two files of one name
in it, and a file that is compressed whole. A `docker save` from before
layouts has `manifest.json` instead: its configuration is named by its hash,
and holds the layers' digests, so that hash is what is shown.

The reader is safe Rust. The layers, which are most of an image and all of its
compressed bytes, are read in a child confined as the package proxy's
(`confine-package-proxy`), for an image from a file as for one by name. It has
the image's file, open to be read, and a socket to its parent, and gives back
the snapshot file of the template. It may make the few system calls it needs, a
list of them, and no other, so also none to come: none takes a path, so it needs
no Landlock and runs on every kernel. It may write 2 GiB: an image's files, at
most 256 MiB, several times. It starts without the environment, holds no
terminal, and ends with its parent. What it says is not believed: its answer is
a line of at most 64 KiB, its errors are escaped, and the snapshot is refused
for its size before it is taken and then checked by the kernel as any snapshot
file.

The parent reads what names the layers: the headers of the archive and the
index, manifest and configuration, 4 MiB of JSON at most each, by their
digests. So the digest the operator approves is not the child's word.

## D5. What the operator approves

`rhizo` shows an image once, before it first runs, and records it in the audit
log. All its text goes through the same escaping as what a cell prints.

```
an image that has not run here before
  image:       python.tar
  digest:      sha256:...
  for:         x86_64
  layers:      4, 41.1 MiB
  files:       5632, 120.2 MiB
  command:     python3
  in:          /
  env:         PATH, LANG, GPG_KEY, PYTHON_VERSION, PYTHON_SHA256
  not kept:    user app, port 80/tcp, volume /data
this run gives it
  network:     tcp:192.0.2.1/32:443
  files:       /data/in from /home/me/in
  memory:      512 MiB
  ...
it takes 124.4 MiB of the VM's memory while it is loaded, beside what --mem
lets each cell use
```

At a terminal it asks; `--yes` answers, and without a terminal and without
`--yes` it stops. The answer is kept in `<state>/images/` under the digest and
the architecture, for its owner alone: the same image does not ask twice, and
a tag that comes to mean another digest does.

The answer is for the image, not for what a run gives it, and the question
says so: the operator types those options each time. The audit record of every
start carries the digest, the options given (of `--env` the names only) and
where the answer came from: asked, kept or `--yes`.

**The image's memory is the VM's, not the cell's.** A cell shares its files
with the template it was made of, and they stay the host's after the template
ends: charged to the cell, an image larger than `--mem` would be past its limit
at once. So the question says how much it takes, and so does the run that loads
it. Later runs share it.

The question comes once the whole image is read and its template made, so
nothing is read from the file after it. With an answer kept no layer is read,
unless the image has to be loaded again.

**An image gives no rights.** Network, views, handles and limits are only
what the options of `run` say, as for any cell. The environment reaches the
cell and nothing else on the host: it never sets a variable of `rhizo` or of a
program it starts.

**The user** is shown and not kept: a cell sees user 0 and can harm only its
own cell. `USER` in an image protects a shared kernel, which is not how cells
are kept apart.

**Credentials** (phase 4): anonymous first. The token service named by the
registry must be HTTPS and, without a login, is asked with no secret. `rhizo
registry login` keeps a user and a password or token once the registry takes
them, in `registries.json` of the state directory, mode 0600, as they are:
whoever can read it as the operator can also use what the operator logs in to.
They are read by the parent of D4's child, never by the child. They go to the
registry they were given for and to the token service it names over verified
TLS, which can be another host, as Docker's is; to no host either sends on to.
That TLS has no post-quantum key exchange: package files are public and checked
by their hashes, but a login recorded today could be read by whoever breaks the
exchange one day, so it is to be a token that can only pull and can be changed.
`~/.docker/config.json` is not read: it can name programs to run.

A registry may send the host on to any `https://` address, and name any as its
token service, those of the operator's own network included. The host then
asks there with a verified certificate and without a credential of anyone
else's. Of what comes back it uses a part only if it has the digest asked for,
and a token only as one to show that same registry.

**Names** (phase 4). `run --image` takes a file at that path first, then an
image pulled by that name; it fetches nothing itself. Names are read as
`docker pull` reads them: without a registry they are Docker's, without a tag
`latest`. `rhizo image pull` fetches what the name stands for now and keeps it
in `<state>/images/` as an OCI layout in a tar archive, under the digest the name stood for, so one reader serves both ways
in. `pins.json` beside it says which digest each name is; only `pull` changes
it, and an image no name stands for any more is removed. Every part is asked
for by its digest and refused if it is another, and the archive takes its name
only once whole. A request sent on goes to `https://` only, five times at most,
and has the token on the registry itself and nowhere else. An address it was
sent on to can hold a signature, so errors name its host only.

**Six layers are fetched at a time.** `gcr.io/distroless/python3-debian13` is
21.5 MiB in 48 layers, and most of the time of a small one goes in waiting for
its host. Seconds of `rhizo image pull` on four of GitHub's machines (run
52978909956, medians of six, the least and the most of the machines):

| At once | Python, 48 layers | `oven/bun`, 84 MiB |
|---|---|---|
| 1 | 10.6 to 20.4 | 0.8 to 2.3 |
| 2 | 5.5 to 10.6 | 0.6 to 1.6 |
| 4 | 3.0 to 5.5 | 0.5 to 1.3 |
| 6 | 2.1 to 4.0 | 0.5 to 1.2 |
| 8 | 1.7 to 3.1 | 0.5 to 1.3 |
| 12 | 1.3 to 2.3 | 0.5 to 1.2 |

More than six gains about a second once per image, for more requests at once to
a registry that may count them. The sizes the manifest gives say where in the
archive each layer goes, so each is written to its place as it comes and none
is held in memory; the bounds are those of the whole image, checked before the
first is asked for. The first that fails ends the pull without waiting for the
others, which end by themselves once they have something to write, and the
unfinished archive goes. They share the registry's token, and the first request
it is too old for renews it for all.

## D6. Dependencies of `cli`

- `flate2` with `miniz_oxide` (permissive licenses, checked by `cargo deny`):
  all layers seen are gzip, and the standard library has no decoder.
- Not `tar`, as planned before. Its reader keeps a long name or an entry's
  records whole before it hands them out, up to the 1 GiB of the image, and
  settles an entry with two names by itself. Reading the headers takes under
  300 lines, all in safe Rust, with no code in them that writes a file.
- `serde_json`, `sha2`, `ureq` and `rustls` are there already.

zstd layers are refused by name until an image needs them. No code comes from
Docker, containerd or a copyleft project; the formats are the OCI's published
specifications.

`cli` also takes `rhizo-abi` and `rhizo-mm` (`xtask/src/deps.rs`), and a flat
memory of its own for D1. The test double took 38 s with the 118 MiB of
`node`.

## D7. A command without another load

**The first `run` of an image leaves it loaded; each later one starts a cell
from its files.** The host's `kill` or `down` ends it. Control protocol 19.

```
rhizo run --image FILE
  host    reads the index, the manifest and the configuration: the digest
  host    the operator's answer (D5): asked, kept or --yes
  host -> kernel   run, files of image sha256:..., argv, env
  kernel  has it:  starts the cell
          has not: "no such image"
  host    reads the layers, sends them (load, as image sha256:...)
  host -> kernel   the same run again
```

**What the kernel keeps.** A template, as now, with two things more: the
digest it was loaded under, and that it is an image. Its cell never runs. It
is there because a snapshot is of a cell: a program of four zero bytes that
the host makes, as an image can name none, or one that `--file` brings.
`--env`, `--file`, `--dns` and the arguments go in the `run`, never in the
template.

**How `run` finds it.** By the digest, in the kernel, each time. The host keeps
no note of what is loaded, so a template of an earlier VM or one that was
killed is never taken for it. The digest is of the manifest, which names one
architecture; the kernel has only one.

- The host computed that digest from the bytes it read (D1), and checked each
  layer against it before it sent any.
- Only the operator loads an image or starts a cell of one. Through a scoped
  socket both are refused, whether the image is there or not, so that the
  answer does not tell which images others run.
- A second `load` of a digest that is there is refused, and the host goes on
  with the one there. So two first runs never leave two. The host also holds
  a lock on `<state>/images/` from the first "no such image" to the end of the
  load, so that the second waits instead of sending 124 MiB for nothing.

**The operator's answer comes first**, also for an image that is loaded. The
question needs the count and size of the files, so the layers are read for it;
with an answer kept, a later run reads no layer.

**Which program starts** is looked up in the files (`PATH`, links, `#!`), so
where they are: in the kernel. The code is the one of D1's start, moved from
`cli/src/image/start.rs` to `rhizo-abi`, where the host's tests and its fuzz
test go on running it. The kernel's refusal has the same words.

The image is hostile input, also there:

- Each step looks up one name of `PATH` and the kernel serves others between
  steps, so a long `PATH` holds nobody up. A name of 4,096 bytes or more is
  passed over, as Linux does. One name follows at most 40 links and 16 KiB of
  their targets, the bounds of `rhizo-fs`.
- `#!` is read once. An interpreter that is a script itself is refused.
- What the program takes is held to the cell's memory limit from its first
  piece on, before there is a cell.
- `exec` checks again what was found, in the cell's own files: a regular file
  there, and a program for this architecture, as for each `execve`. A cell's
  files have no permission bits, so a file the image did not mark executable
  starts.

**While the image is being loaded** a `run` is answered "no such image": it is
there only when it is whole. The host that asked waits for the lock above; one
that does not hold it sends its own load, which is refused at its end if the
first was faster, and uses the image that is there.

**What one run leaves for the next: nothing.** The cell is made by `exec`, as
one of a program the kernel ships: its own address space, `AT_RANDOM`,
arguments and environment, and its own copy of the tables of files, in which
`--file` and `/etc/resolv.conf` are written. The template is only read. The
control test runs a command with a secret in an argument, in `--env` and in
`--file`, which also writes one over a file of the image; the next run looks
for all four in its memory and its files.

**What domains share.** Each run is a root, so a domain. The image is not
published, so by the rules that exist a cell maps no frame of another domain,
nor of the image:

| | Shared between runs | A cell's write |
|---|---|---|
| blocks of the files | yes, and never mapped into a cell | copies the block, always |
| frames of its programs and libraries | no: each run gets its own when it maps the file | in place, its own |
| the tables of files | no: copied whole at the start, for `/etc/resolv.conf` | in place, its own |

"Always" holds also when the image was killed and one cell is left: the run
marks the image as one with a copy in another domain, and its files stay as
`keep-template-files` says. Whether an image is loaded shows in how long a
start takes, and a start is the operator's to see.

This needs no new kind of file. A file that is not published is private
today, and mapping it gives the cell its own frames.

**What it costs** (`python:3.13-slim`, a release build, x86_64):

| | Not published (this design) | Published |
|---|---|---|
| Loaded | 126 MiB of the VM | 213 MiB |
| Each run beside it | 13.0 MiB | 5.6 MiB |
| Instructions of `python3 -c 1` | 80.8 M | 77.8 M |
| First output of `print(1)`, Xeon 6975P-C | 14.0 ms | 13.3 ms |
| The same, EPYC 7763 | 17.6 and 17.8 ms | 16.6 and 16.2 ms |
| First output after `import json, ssl`, Xeon | 81 ms | 81 ms |
| The same, EPYC | 107 ms | 105 ms |

The times are from the start of `rhizo run`, under KVM on GitHub's runners,
the median of 30 runs in each of two VMs. Up to 11 runs at the same time take
less memory this way. Before this change each run took 126 MiB.

A mapping is filled whole and at once, not page by page as it is touched.
Filling on touch would save part of the 7.4 MiB; that is a change of its own,
for all private files, once somebody needs it.

**Choices not taken.** *One image loaded per domain:* about 3 s and 126 MiB for
each run, which is what this section is to end. *Published:* faster by the
table above, but runs of different domains would map the same frames of code.

**It is seen.**

- `rhizo ps` shows `image` as its state, with `sha256:` and 12 digits, and
  `rhizo stats` the memory it holds, 126 MiB here.
- The first run says: `the image stays loaded as 3 (126 MiB) and later runs
  start from it: rhizo kill 3 ends it`.
- A `run` or a `load` refused for want of memory names the images that are
  loaded, their sizes and `rhizo kill`.
- After `kill`, cells that run go on, and what they share comes back with the
  last of them (D3 of `count-inherited-memory`). The next run loads it again.

**Whose memory:** the host's, as `count-inherited-memory` says: `--mem` counts
what a cell writes, never the image. It is no longer once per start, so the
question and the help change: "126 MiB of the VM's memory while it is loaded".

**What ends with it.** The template of each start, the only one that could be
left by a `SIGKILL`; the `AT_RANDOM` that the cells of one image shared; and
the refusal of `--volume`, `--accel`, `--modules` and `--cpu-profile`, which
`run` takes. `--builder` stays refused: builder cells are `module build`'s.

**An older kernel** (protocol 18) has none of this: `run --image` says that
this VM's kernel is older than `rhizo`, and to end it with `rhizo down` and
start a new one with `rhizo up`. Two ways to start an image would be two to
keep right.

In three pull requests: the lookup of the program moved to `rhizo-abi`,
nothing else changed; protocol 19 and the kernel; `rhizo` on top of it.

## D8. What does not run

- **More than one process.** `docker-entrypoint.sh` of `node` ends in `exec`;
  `bash` runs its own commands and no others. Until `add-cell-processes`, the
  host refuses an entrypoint that is a script of a shell and says to pass
  `--entrypoint`: `rhizo run --image node:22-slim --entrypoint node -- -v`.
  A shell itself starts, with a line that says what may fail: `CMD python
  app.py` is `/bin/sh -c`. In Debian 13, `bash` changes place with the last
  command it runs and prints what it should; `dash`, which is its `/bin/sh`,
  does so only for `exec python app.py`, and else ends in "Permission denied"
  or "Cannot fork".
- **More than 256 MiB of files, or 16,384 entries.** Refused with the numbers.
- **More memory than the VM has.** While it loads, the kernel holds the file
  and the files decoded from it: twice the data for a moment. `python` needs
  288 MiB and the default VM has 256. `rhizo` knows the size before it sends:
  it refuses at once and names the `--memory` to start the VM with. Decoding
  while the file arrives would halve it; that is the transfer's design, not
  this one. Measured again after `resume-files-once`: a template of 124.4 MiB
  loads in 288 MiB and not in 280. `rhizo` refuses under twice the file and
  32 MiB more.
- **What needs `/proc`.** An image has none. The host adds
  `/etc/resolv.conf`, `/etc/hosts` and `/etc/hostname`, as Docker does. `/dev`
  and file locks came to the kernel after this was written (`add-device-files`,
  `add-file-locks`): phase 2 runs again the commands that failed for them
  (`perl -e`, `sqlite3` on a file).

## Order

| Phase | Pull requests | A user can |
|---|---|---|
| 1 | links and the bound, in the kernel | nothing new; programs in cells make and follow links |
| 2 | `run --image FILE` | run `python:3.13-slim` from a saved file, one load per command |
| 3 | a cell from a loaded template's files (protocol) | run any command of a loaded image in milliseconds |
| 4 | the registry and the pin; the confined reader | run it by name |
| 5 | after `add-cell-processes`: scripts, `bash`, `node`'s entrypoint | run most images as they are |

Phase 1 comes alone because no program of an image starts without links and
they change the snapshot format.

`rhizo run ./my-program` for one static or dynamic file is the same path
without layers: a few lines after phase 2.

## Decided by the coordinator

1. Real links in the kernel, not copies made by the host: those double an
   image and stop at `python`.
2. Snapshot format version 23 is reserved for phase 1. The bound on files
   needs no version, but a file with more than 4,096 entries does not load in
   an older kernel, which says it is corrupt.
3. A saved file first, the registry later. The file has every hostile layer of
   the other, and no network, credentials or pins.
4. Phase 2 reads and loads the image again for each run, and keeps only the
   operator's answer; phase 3 replaces that step.
5. A device node outside `dev` refuses the image. The kernel has its own
   `/dev`, so what an image brings there is left out, and `rhizo` says so.
6. An absolute link in a view is `EXDEV`. The cost: a view of `/usr` of an
   image has some links that do not open.
7. The operator is asked once per digest; `--yes` for scripts. Without a
   question, a tag typed wrong runs a stranger's program with the network and
   views the command line gave.
8. The reader is confined from phase 4, on two conditions for phase 2: the
   fuzz test of task 2.1, and a help text that says a file is as trusted as
   its origin.
9. 16,384 entries (D3).
