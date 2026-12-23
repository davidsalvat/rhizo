# Proposal

## Why

A cell can panic the kernel with the default limits. A fork shares its
source's files and copies what it changes at its first change. Nobody asks
whether there is memory for that copy.

A cell makes 4,095 directories with names of 255 bytes and is forked 200
times in one call (the bound is 1,024). Each copy removes one name. On main
at 1ad3390, in a 192 MiB VM on x86_64, 108 copies do so and then:

    PANIC ... memory allocation of 255 bytes failed

Each first removal copies the whole directory: 1.3 MB of kernel heap in
4,782 allocations, counted for nobody.

## What Changes

- Before a cell's call copies anything of files it shares, the kernel asks
  for the size of the copy. Refused, the call fails with `ENOMEM` (a write
  of file data: `ENOSPC`, as today) and changes nothing.
- A copy counts the names it inherited for itself as it copies them, each
  once.
- The same check covers the host's operations and the files of a live view.
- A directory's copy shares the names with the original: 182 KB in 687
  allocations instead of 1.3 MB in 4,782.
- Creating a file walks its path once instead of twice, and removing a
  file's last name no longer copies its record first. This pays for the
  checks.

## Impact

- Specs: `isolation`, `files`.
- Code: `crates/rhizo-fs` (`lib.rs`, `io.rs`, `view.rs`, `rhizo.rs`,
  `codec.rs`, and for shared names `store/attach.rs` and
  `store/commit.rs`), `crates/rhizo-abi` (`lib.rs`, `files.rs`, `poll.rs`,
  `sockets.rs`), the host's operations in `kernel/src/cell`.
- No change to the snapshot format or the control protocol.
