## ADDED Requirements

### Requirement: A new cell maps only the stack it starts with
A new cell's stack SHALL start with exactly the pages its initial stack
(strings, `argv`, `envp`, the auxiliary vector) takes mapped: one page for
a program with short arguments; the rest grows on demand. An initial stack
that does not fit in 64 KiB SHALL be refused before any of its pages is
mapped.

#### Scenario: Only the stack pages the arguments take
- **WHEN** the kernel spawns the same program with short arguments, with arguments that end one page lower and with arguments that end two pages lower
- **THEN** the second and third cells are charged exactly one and two frames more than the first

#### Scenario: Arguments over several pages
- **WHEN** a program is started with arguments and an environment that span several pages
- **THEN** it reads every string, pointer and auxiliary-vector entry as on Linux, and only the pages from its initial stack pointer to the top of the stack are mapped

#### Scenario: Arguments too large
- **WHEN** the initial stack would take more than 64 KiB
- **THEN** the spawn fails as out of memory and no page of the stack is mapped
