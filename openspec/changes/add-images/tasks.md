# Tasks

## 1. Links and files in the kernel (snapshot format 23)

After pull requests 2 and 3 of `bound-file-copies`, which count the larger
tables of 1.2. The delta of `isolation` changes one number and adds a scenario:
take the rest of that requirement as it stands in main when 1.2 opens.

- [x] 1.1 `rhizo-fs`: a link as a kind of node, followed in the path walk as the `files` delta says, never out of a view; removing, renaming and listing act on the link; its target counts against the cell's memory. Verify: host tests for each scenario, and a property test that no path through links leaves a view, also when a link is replaced at every step of the walk.
- [x] 1.2 The bound of 16,384. Verify: host test at the bound; the cost of the first change in a copy of a full tree, in the pull request.
- [x] 1.3 The format version with links, its checks and the upgrade, and the mark of a directory another cell could write in (D2). Verify: round trip and forged-target tests, a file of the version before loads, the decoder's fuzzer, and a test of each road of D2's table that has code of its own.
- [x] 1.4 `rhizo-abi`: the calls of the `linux-abi` delta, `symlink` among them. Verify: a C cell whose output on Linux is the expectation; a cell that makes links until refused; two cells that open each other's links in a shared directory.
- [x] 1.5 No file, fork or resume count rises measurably in `cargo xtask bench --icount-only`. Measured on x86_64 against main before links: forks level, `cell.make_file_insns` +0.17 % (7 instructions), `cell.crowded_resume_insns` +0.14 % (22), accepted by the coordinator as the cost of links. Verify: CI's counts in the pull request (AArch64 is frozen).
- [ ] 1.6 A resume attaches a cell's shared directories, and decodes the files in them, in steps, before `share_view` is given to cells or operators. Verify: a host test that no step grows with what the directories hold, and that a resume cut between two steps leaves no directory half attached.

## 2. `rhizo run --image FILE`

- [x] 2.1 `cli/src/image/layers.rs`: layers to a tree of plain names, by the table and the limits of D4. Verify: a host test for each row of the table and each limit, among them a bomb, a path through a link and a lying size; a fuzz test that a tree it accepts has no name with `/`, `.` or `..` (required by decision 8).
- [x] 2.2 Saved images: `docker save` and OCI layouts, digests before use, one reading (D4), the architecture chosen. Verify: host tests with small images made by the test, one with a wrong digest and one replaced between showing and use.
- [x] 2.3 The template from the tree (D1): program found through `PATH` and links, `#!`, arguments, environment and working directory; `/etc/resolv.conf`, `hosts` and `hostname`; refused before sending when the VM is too small, naming the memory it needs (D8); `/run` of the image a link or a file: the cell sees the kernel's `/run/rhizo`, or the image is refused before it is sent; the option's help says a file is as trusted as its origin. Verify: a test of each `/run`, and a control test runs a C program from an image made by the test and reads its output and exit status.
- [x] 2.4 What the operator sees and answers, the kept answer (D1), the audit record with the options given (D5). Verify: host tests of the text with control characters, that no terminal and no `--yes` stops it, that a file replaced during the question or after the answer does not run under it, and the modes of the directory and its files.
- [x] 2.5 `python:3.13-slim` from a file `docker save` wrote, in the workflow that already downloads pinned files, by digest. Verify: it prints 42 on both architectures (done on x86_64; AArch64 is frozen, #867).

## 3. A command without another load (control protocol: number from the coordinator)

- [x] 3.1 The lookup of an image's program in `rhizo-abi`, one name a step (D7). Verify: the host tests and the fuzz test of 2.3 run it there; `each_step_looks_up_one_name`.
- [x] 3.1b Protocol 19 (done on x86_64; AArch64 is frozen, #867): `load` as an image, not published, and `run` from its files by digest, which marks it as copied to another domain so that its files stay (D7). Verify: control and in-kernel tests of two commands of one image; of a secret of one run (argument, `--env`, `--file`, a file written) not found by the next; of two loads of one digest; of both requests refused to a scoped client; of a run's budgets, there from its start; of two runs that map no frame in common; and of a write that copies after the image was killed and the other domain's cell ended.
- [x] 3.1c (done on x86_64; AArch64 is frozen, #867) `rhizo run --image` on it, `ps`, `stats` and the texts (D7). Verify: control tests of two first runs at once, of a run after `kill`, and of a refusal for want of memory that names the image.
- [x] 3.2 (done on x86_64; AArch64 is frozen, #867) A benchmark of a start from a loaded image, in `bench/README.md`. Verify: the metric in a `bench` run.

## 4. From a registry

Not before section 3 is in: until then the cells of one image share `AT_RANDOM` (D1).

- [x] 4.1 Names, the token service, manifests and layers over verified TLS, redirects without credentials, the pin and `rhizo image pull` and `ls`. Verify: host tests against a fake registry that redirects, moves a tag and sends a wrong layer.
- [x] 4.2 The reader in a confined child (D4). Verify: the proxy's confinement tests, for this child.
- [x] 4.3 `rhizo registry login` (D5). Verify: the fake registry sees the credential, and no other host, log or snapshot does.

## 5. After `add-cell-processes`

- [ ] 5.1 Entrypoints that are shell scripts, and the images of D8. Verify: `node:22-slim` and `redis:8-alpine` start as they are. Waits for `add-cell-processes` 6.1, 6.2 and 7.1, all of it: the entrypoint of `node:22-slim` stops at its line 7, a command substitution ("Cannot fork"), that of `redis:8-alpine` at its line 98 ("can't fork: Function not implemented"), both on x86_64 with the script given to `sh`. Until then `--entrypoint node` and `--entrypoint redis-server` run both: `node` evaluated an expression and talked to itself over TCP, `redis-server` came to accept connections, though no client was tried. What is left once there are processes: `run --image` no longer refuses such an entrypoint when it is given `--procs`.
