# isolation delta

## ADDED Requirements

### Requirement: Kernel predictions separated from cells
Each CPU SHALL turn on at start, before it runs a cell, the separation the
hardware offers between what cells and the kernel train in the branch
predictors: enhanced IBRS, `BHI_DIS_S` and STIBP on x86_64, AutoIBRS on
AMD. No switch and no system call SHALL write these registers.

#### Scenario: Bits read back
- **WHEN** the registers are read on every CPU after start
- **THEN** each bit the CPU offers and the kernel uses is set, and still is after cells ran

#### Scenario: CPU without them
- **WHEN** a CPU offers none of them
- **THEN** no register it lacks is read or written, and cells run

### Requirement: Missing speculation protections reported
The kernel SHALL say at start, in one line, which protections of this
capability are not visible to it, and SHALL print nothing when none is
missing. It SHALL NOT say that the CPU lacks them: a hypervisor may hide
what the CPU has, and may use it for the guest.

#### Scenario: A CPU that lacks one
- **WHEN** the kernel starts on a CPU without a barrier for its predictors
- **THEN** before the first cell runs the console names it, says that no barrier keeps cells of different domains apart, and that domains that do not trust each other need a VM each

### Requirement: Performance counters stay the kernel's
A cell SHALL NOT read or program the CPU's performance counters, on any
CPU, whatever the hypervisor left in the register that allows it.

#### Scenario: Reading a counter
- **WHEN** a cell reads the cycle counter of the performance unit (`PMCCNTR_EL0`, `rdpmc`)
- **THEN** it is killed with a fault report

### Requirement: Cell-chosen indices bounded under speculation
A number a cell chooses SHALL index a kernel table only after it was
bounded without a branch, so that a mispredicted check never reads past the
table. A number out of range SHALL get the same answer as before.

#### Scenario: Bounded index
- **WHEN** an index is bounded to a table of any length, zero included
- **THEN** an index below the length is unchanged and any other becomes 0

#### Scenario: Address outside the cell's half
- **WHEN** a system call copies to or from an address past the end of the cell's half
- **THEN** it returns `-EFAULT`, and an address that a wrongly guessed check lets through has the bits above that half cleared before a table is read

#### Scenario: Descriptor out of range
- **WHEN** a cell passes a descriptor past its table, up to 2^32 - 1, to a call that takes one
- **THEN** the call returns `-EBADF`

### Requirement: Predictors flushed between domains
When a CPU is about to run a cell of another domain than the last one it
ran, the kernel SHALL first issue the CPU's predictor barrier, where it has
one. It SHALL NOT issue it between cells of one domain.

#### Scenario: Two domains
- **WHEN** a cell of one domain and a cell of another take turns on one CPU
- **THEN** the kernel issues one barrier per change of domain

#### Scenario: One domain
- **WHEN** two cells of one domain take turns on one CPU, with idle time between them or without
- **THEN** no barrier is issued after the first

#### Scenario: Moved to another domain
- **WHEN** a cell moves to another domain and runs again on the same CPU
- **THEN** a barrier is issued before it runs

#### Scenario: Threads on several CPUs
- **WHEN** a thread of a cell joins on a CPU that last ran another domain
- **THEN** a barrier is issued on that CPU before it runs

### Requirement: CPU buffers cleared before a cell runs
On x86_64 CPUs that leak their internal buffers, and that show their
microcode can clear them, or where the host forces it, the kernel SHALL
clear them on every return to a cell and before a CPU halts. Otherwise no
return SHALL run an instruction for it.

#### Scenario: Every return
- **WHEN** the clearing is forced and a cell comes back from a system call, a fault, an interrupt and a switch, and starts for the first time, on 1 and on 4 CPUs
- **THEN** each return counts one clearing

#### Scenario: Same behavior both ways
- **WHEN** cells make system calls, fault, fork and switch with the clearing forced on and then off
- **THEN** they behave the same

### Requirement: Branch history cleared on entry
On AArch64 CPUs where a cell's branch history steers the kernel's
predictions, the kernel SHALL clear the history on every entry from a cell,
before its first indirect branch. CPUs that need a
firmware call for it SHALL be reported at start.

#### Scenario: Same behavior both ways
- **WHEN** cells make system calls, fault, fork and switch with the clearing forced on and then off
- **THEN** they behave the same
