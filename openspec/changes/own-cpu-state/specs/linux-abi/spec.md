## ADDED Requirements

### Requirement: Floating-point errors as signals
A floating-point error that a program unmasked and the CPU reports SHALL
raise `SIGFPE` on the faulting thread, also one of the x87, and SHALL end
the cell when that signal is blocked, ignored or at its default action.

#### Scenario: x87 division by zero
- **WHEN** a cell on x86_64 unmasks the x87's division by zero and divides 1 by 0, with a handler for `SIGFPE` and without one
- **THEN** the handler runs, and without one the cell ends as for any fault

#### Scenario: An error left pending
- **WHEN** a cell leaves an unmasked x87 error pending over many yields, and other cells use the x87 on the same CPU between them
- **THEN** neither they nor the kernel see the error, and the first cell meets it at its next x87 instruction that waits
