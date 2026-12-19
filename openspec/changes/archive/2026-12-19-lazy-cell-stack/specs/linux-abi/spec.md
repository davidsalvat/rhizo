## ADDED Requirements

### Requirement: A stack partly mapped in copies
A cell's stack SHALL grow on demand from the page below its initial stack
on, in the cell and in every copy of it (a fork, a cell started from a
template, a resume and a load of its snapshot), each copy keeping the
stack pages it had and its new pages counted against its own memory.

#### Scenario: A stack partly mapped across copies
- **WHEN** a cell fills 48 KiB of stack frames after its spawn, and is then forked, frozen as a template and copied, suspended and resumed eagerly and lazily, and its snapshot's bytes loaded, on 1 and on 4 CPUs
- **THEN** the cell and every copy find their frames intact, fill 512 KiB more stack below them, exit with 0, and every frame comes back
