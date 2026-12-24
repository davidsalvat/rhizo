# Proposal

## Why

The security study of files and connections found that a snapshot file
carries live authority of the cell it was saved from. A suspended cell's
listeners, connections and channel endpoints stay parked in the kernel
under a key its snapshot records, and `rhizo save` copies that key into
the file. Whoever is first to resume a record with the key gets the
socket. While the original is still suspended in the same boot:

- a loaded copy takes its connections. The copy, a root with egress
  `none`, reads and writes them outside any policy and budget; the
  original finds them reset;
- the rule that a loaded cell gets no channel endpoint looks at the
  socket type written in the file: an endpoint's record edited to say
  `stream` gives the copy the original's endpoint, with its grant;
- ending the loaded copy, even one never resumed, closes the original's
  parked sockets.

"Loaded snapshots hold no authority" already says otherwise for handles;
a live connection is authority too.

## What Changes

- Only the suspended cell itself, resumed in place, takes back what it
  parked. A cell made from bytes (`rhizo load` alone, under a parent, of a
  diff, as a template, or of a subtree) finds its connections reset, its
  listeners bound again in its own network and its endpoints closed, as in
  another boot, whatever its file says.
- The kernel records which cell parked each socket, and one function takes
  it back: it checks the cell and applies its policy.
- A snapshot read from bytes names no parked socket.
- Ending a suspended cell closes what that cell parked and nothing else.

**Behavior removed:** a program that moved a live connection from one cell
to another through a file, within one boot, no longer can.

### Out of scope

- The snapshot format: files keep the field, which readers ignore.
- Resume in place, forks and templates: unchanged.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `networking`: who a parked socket comes back to, and what ending a cell
  closes.
- `snapshots`: a parked record read from bytes names nothing.

## Impact

- `crates/rhizo-net` (`adopt`, `import`, `unpark`), `crates/rhizo-snapshot`
  (`sockets`), `kernel/src/cell/sockets.rs`.
- Nothing is added to a fork, nor to the resume of a cell without sockets.
