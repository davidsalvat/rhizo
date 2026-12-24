## ADDED Requirements

### Requirement: Registers hold nothing of another cell
No register that cell code can write SHALL hold, when another cell runs on
that CPU, a value the first cell left there: the kernel SHALL load it for
the thread it enters, reset it when the CPU changes cell, or make writing
it from a cell fault. This SHALL hold on both architectures, on every CPU,
and with and without KPTI.

#### Scenario: Reading what others wrote
- **WHEN** cells that write every register the kernel does not save per thread share the CPUs with cells that only read them, on 1 and on 4 CPUs
- **THEN** the readers always find them as a program starts with them

#### Scenario: Registers no cell may write
- **WHEN** a cell writes a register that the kernel does not load or reset
- **THEN** the cell ends as for any fault

### Requirement: A thread keeps its thread pointer
A thread SHALL run with its own thread pointer whatever another cell did to
the register that holds it, also when both have the same value.

#### Scenario: A sibling changes its thread pointer
- **WHEN** a copy of a template changes its thread pointer without a system call, many times, while other copies with the same thread pointer run on the same CPUs
- **THEN** each of the others keeps its own thread pointer and finishes
