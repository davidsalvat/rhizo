# Tasks

## 1. After task 2.1 of `diff-save` is merged

- [x] 1.1 Kernel: `inside` answers for an entry with a pending placement
  from its parent (D4). Verify: the `control` step loads a suspended cell
  through a scoped socket under the scope's root, then lists, resumes and
  kills it there, while a socket scoped to another cell is refused all
  three.
- [x] 1.2 Kernel: the minimum rate in `Host::stream` (D2) and the endpoint
  in the audit record (D3). Verify: the `control` step answers a `load`
  one byte at a time, each within 9 s of the last, and the load fails as
  stalled; `rhizo audit tail` shows the endpoint of a scoped save and not
  its token.
- [x] 1.3 `rhizo scope` opens the transfer and copies to the client's
  descriptor (D1). Verify: a host test wraps a `save` whose request names
  another address and finds the relay's in what goes on; the `control`
  step saves and loads a cell through a scoped socket, and a listener at
  the address the client named gets no connection.
- [x] 1.4 A transfer ends whatever the client's descriptor does (D1).
  Verify with host tests of the relay against a stand-in for the kernel:
  - a `load` from a pipe that never gives a byte ends when the client
    disconnects, when the kernel's connection closes and when the kernel
    refuses the request, each in a case of its own;
  - a `load` that stalls and a `save` to a pipe nobody reads end when the
    kernel gives up;
  - a `load` whose descriptor ends before the announced size fails with
    its own text;
  - a fifth transfer at once is refused;
  - a read-only pipe passed for a `save` is refused;
  - after each case the process has the threads and the descriptors it had
    before (`/proc/self/task`, `/proc/self/fd`).
- [x] 1.5 Docs: `docs/cell-hierarchy.md` says how a scoped client saves and
  loads.
- [x] 1.6 Kernel: a resume whose placement is refused keeps the cell
  waiting for the same parent (D4). Verify: the `control` step loads a cell
  too big for its parent through a scoped socket; two resumes are refused,
  and the same client lists and kills it.
