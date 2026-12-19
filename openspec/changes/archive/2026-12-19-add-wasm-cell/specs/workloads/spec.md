## ADDED Requirements

### Requirement: WebAssembly tools in a cell
A WebAssembly module SHALL run as a tool in an ordinary cell, with no
kernel change: the `wasm` cell, a static program embedding the `wasmi`
interpreter, instantiates it with host functions that are each one Linux
system call (`write`, `read`, `yield`, `id`), refuses ranges outside the
module's memory with `-EFAULT`, and prints what it prints on Linux.

#### Scenario: Built-in request
- **WHEN** the `wasm` cell runs with no argument and an empty standard input
- **THEN** it prints the answer recorded from Linux in `cells/expected.rs`, exits with 0, and every frame comes back

#### Scenario: Request on standard input
- **WHEN** the host writes a request into the `wasm` cell's standard input and closes it
- **THEN** the tool prints the answer Linux prints for the same input and exits with 0

### Requirement: WebAssembly state across copies
A WebAssembly module's state in a cell (its globals, its memory, and the
interpreter's stack in the middle of a call) SHALL survive a fork, a
template, a suspend and a resume: copies continue it, and each copy's
later writes stay its own.

#### Scenario: Suspended after every step
- **WHEN** `wasm session` is suspended after every scheduling step, its snapshot exported to bytes, loaded and resumed, eagerly and lazily
- **THEN** its whole output equals Linux's

#### Scenario: Forks and copies
- **WHEN** `wasm session`, paused after `ready`, is forked twice, frozen as a template and copied twice, and suspended and resumed eagerly and lazily, on 1 and on 4 CPUs
- **THEN** every copy prints the same state as an uninterrupted run, then finds only its own id in the module after its siblings wrote theirs, exits with 0, and every frame comes back
