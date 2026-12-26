# Tasks

- [x] 0.1 What needs no new protocol: the record of a load has the size and
  CRC-32C of the bytes the kernel took, in as many records as it takes (D4),
  and `rhizo`'s `saved` and `loaded` records the CRC that crossed (D3); verify
  `cargo xtask test --only control`: the kernel's record of a rebuilt diff's
  load and `rhizo`'s name one CRC, which is not the diff file's
- [x] 1.1 `rhizo-control`: kind `saved` (35), the rights byte of `scoped`,
  version 14 (D1, D5, D6); verify `cargo test -p rhizo-control`: round trips,
  an unknown bit refused, a scope without the right not said in version 13
- [x] 1.2 The kernel records every save before it connects, a cut one again
  (D1, D2); verify `cargo xtask test --only
  control`: a save of each kind leaves one record whose size and CRC are those
  of the bytes received; a listener that closes halfway leaves two, and one
  that refuses says 0 bytes
- [x] 1.3 No record, no save (D7); verify `cargo test -p rhizo-control`: a
  full ring says it dropped the record; and `cargo xtask test --only control`
  over a vsock: with the host not reading and the channel's queue filled by a
  cell's output, a save is refused, its listener gets no connection, and the
  same save succeeds once the host reads. The pull request has the time the
  wait adds to a save
- [x] 1.4 The kernel's record of a save and `rhizo`'s name one CRC (D3);
  verify the same step, with the diff saved there
- [x] 1.5 `rhizo scope` hands over a save only once the log has the kernel's
  record (D7); verify `cargo test -p rhizo-cli`: with a log whose append fails,
  the client's descriptor stays empty and the save is refused with the reason;
  once an append works, the same save succeeds; with an old record of the same
  cell and port in the log and an append that fails, it is refused; and nothing
  is read from the kernel's connection before the record is there
- [x] 2.1 The kernel refuses a scope without the right (D5); verify the same
  step: `save`, `--track`, `--since`, `--tree`, `--with-views`, and the save of
  a cell the client froze into a template, are each refused and audited, no listener gets a connection, and
  `output` still works; each save succeeds with the right
- [x] 2.2 `rhizo scope --save` and the refusal on protocol 13 (D5, D6); verify
  `cargo test -p rhizo-cli`
- [x] 2.3 `rhizo down` ends a VM of any protocol (D6), and a host test holds
  the version that cells write by hand to the crate's; verify `cargo test -p
  rhizo-cli -p rhizo-control`
- [x] 3.1 `docs/cell-hierarchy.md` and the command's help say what a scope
  gives with and without the right; verify `cargo xtask check`
