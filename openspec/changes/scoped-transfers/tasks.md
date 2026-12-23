# Tasks

## 1. After task 2.1 of `diff-save` is merged

- [ ] 1.1 Kernel: `inside` answers for an entry with a pending placement
  from its parent (D4). Verify: the `control` step loads a suspended cell
  through a scoped socket under the scope's root, then lists, resumes and
  kills it there, while a socket scoped to another cell is refused all
  three.
- [ ] 1.2 Kernel: the minimum rate in `Host::stream` (D2) and the endpoint
  in the audit record (D3). Verify: the `control` step answers a `load`
  one byte at a time, each within 9 s of the last, and the load fails as
  stalled; `rhizo audit tail` shows the endpoint of a scoped save and not
  its token.
- [ ] 1.3 `rhizo scope` opens the transfer and copies to the client's
  descriptor (D1). Verify: a host test wraps a `save` whose request names
  another address and finds the relay's in what goes on; the `control`
  step saves and loads a cell through a scoped socket, and a listener at
  the address the client named gets no connection.
- [ ] 1.4 Docs: `docs/cell-hierarchy.md` says how a scoped client saves and
  loads.
