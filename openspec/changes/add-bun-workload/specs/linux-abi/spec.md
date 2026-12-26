# linux-abi

## ADDED Requirements

### Requirement: Advice on the lowest addresses
`madvise` SHALL answer `ENOMEM` for a range that starts below the first
address a cell may map, where nothing is ever mapped.

#### Scenario: Asking whether the lowest pages are mapped
- **WHEN** a cell calls `madvise(0x1000, 4096, MADV_NORMAL)`
- **THEN** it receives `ENOMEM`

### Requirement: A program reads itself
Opening `/proc/self/exe` for reading SHALL give the executable the cell was
started from, and `/proc/self/maps` SHALL hold a line for the main thread's
stack in Linux's format.

#### Scenario: Mapping its own code
- **WHEN** a cell opens `/proc/self/exe` and maps a page of it readable and executable
- **THEN** the page holds the bytes of its executable at that offset

#### Scenario: Bounds of the main stack
- **WHEN** the main thread of a glibc program calls `pthread_getattr_np`
- **THEN** it succeeds and the stack it names holds the thread's stack pointer
