# isolation (delta)

## ADDED Requirements

### Requirement: Output waits for memory only promised
Memory that is free but promised to what other cells print SHALL be waited
for before a cell's output is given up, 200 us at most, and a system call
SHALL wait so at most once each time it runs (a long print that gave up the
CPU runs again). No other cell's network calls SHALL wait for a
print's room.

#### Scenario: A cell prints while the memory is promised to another
- **WHEN** a cell prints while the memory its capture needs is promised to another cell's, which then takes it or not
- **THEN** what it printed is captured if the memory is there once that is settled

#### Scenario: A promise that does not end
- **WHEN** a cell prints in several pieces while the memory is promised to another cell's, which never settles it
- **THEN** the call ends after one wait of 200 us, and what was not captured is counted

#### Scenario: A print that ends short
- **WHEN** a cell asks to print 1 MiB from memory it has only the beginning of
- **THEN** the kernel keeps memory for what was printed, not for 1 MiB
