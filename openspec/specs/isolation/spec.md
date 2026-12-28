# isolation Specification

## Purpose
What keeps one cell from reaching the kernel, another cell or memory it was not given, under hostile input: the threat model reviewed in `docs/security.md` and the checks that hold it.

## Requirements

### Requirement: The kernel half is out of every cell's reach
A cell SHALL NOT read, write, map, unmap or change the permissions of
kernel memory, by its own instructions or through any system call. A cell's
addresses end at `USER_END` (`0x7fff_ffff_f000`, as Linux's
`TASK_SIZE_MAX`): every copy between a cell and the kernel SHALL refuse a
range that reaches past it, whatever the page tables say, and no mapping
call SHALL change an entry for an address past it.

#### Scenario: Kernel pointer passed to a call
- **WHEN** a cell passes a kernel, non-canonical or last-page address as the buffer, path or result of any call that takes one
- **THEN** the call returns `-EFAULT` and kernel memory is unchanged

#### Scenario: Kernel range passed to mprotect or munmap
- **WHEN** a cell asks `mprotect` for any permissions, or `munmap`, on a range in the kernel half
- **THEN** `mprotect` returns `-ENOMEM`, `munmap` returns `-EINVAL`, and no kernel page-table entry changes

#### Scenario: Writing kernel memory
- **WHEN** cell code writes to a kernel address
- **THEN** the cell is killed with a fault report naming the address and a write, and the kernel keeps running cells

### Requirement: Hostile calls get answers, not crashes
Whatever call number and arguments a cell passes, the kernel SHALL answer
with a value or a negated Linux `errno`, SHALL NOT panic, and SHALL leave
kernel memory unchanged; once the cell ends, every frame it held SHALL be
free again. No count of references to a frame that a cell can grow
(mapping one file page again and again) SHALL overflow or panic: past its
bound, the cell gets a copy of the page instead.

#### Scenario: Random calls
- **WHEN** a cell makes 20000 system calls with numbers and arguments from a fixed-seed generator, next to another cell
- **THEN** every result is a value or an errno, both cells finish, and running it again leaves memory as it was

#### Scenario: One page mapped without end
- **WHEN** a cell maps the first page of a file of its own 70000 times, next to another cell
- **THEN** every mapping reads the file's bytes, both cells finish, the kernel keeps running, and every frame comes back

### Requirement: State the kernel loads stays the cell's
The kernel SHALL refuse values that would fault in the kernel itself when
it enters the cell: a thread pointer past `USER_END` (`arch_prctl` answers
`-EPERM`), an executable segment past `USER_END`, a first instruction (an
executable's entry point, or its interpreter's at its load address) at or
past `USER_END`, and a snapshot whose program counter (or, on x86_64,
thread pointer) is past `USER_END` or whose `MXCSR` has reserved bits set.

#### Scenario: Kernel thread pointer
- **WHEN** a cell on x86_64 calls `arch_prctl(ARCH_SET_FS)` with a kernel or non-canonical address
- **THEN** it receives `-EPERM` and its thread pointer is unchanged

#### Scenario: Tampered snapshot
- **WHEN** the bytes of a snapshot hold a kernel program counter
- **THEN** reading them fails with a format error and nothing is resumed

#### Scenario: Entry point past the cell
- **WHEN** a program, or the interpreter it names, has an entry point that lands at or past `USER_END`
- **THEN** starting it fails with `BadEntry` and every frame taken is given back

### Requirement: Bounded kernel work per call
The kernel runs a system call to its end without preemption, so no call
SHALL take time proportional to the size of an empty range: walks over a
range SHALL skip unmapped space one empty table entry at a time, and
`mprotect` SHALL stop at the first page it cannot bring in. `mmap` and
`brk` SHALL refuse memory that cannot be had before zeroing any of it.

#### Scenario: Call storm
- **WHEN** a cell calls `munmap` and `mprotect` over terabytes of unmapped space without pause, next to another cell
- **THEN** the other cell runs to its end

### Requirement: Bounded kernel memory per cell
The kernel memory a cell's actions take SHALL be bounded or counted like
its pages: at most 4096 files and directories per cell, each created only
when memory for it can be had (`-ENOSPC` otherwise); a `getdents64` answer
of at most 64 KiB; at most 1 MiB of captured output; and one console
report per unknown call number below 1023, and a single one for all larger
numbers.

#### Scenario: Endless names
- **WHEN** cells make directories with the longest names until refused, while another cell takes all memory it can
- **THEN** each is refused with `-ENOSPC`, all end, the kernel keeps running, and every frame comes back

#### Scenario: Connections still closing
- **WHEN** a cell closes as many connections through the network card as it may have sockets, and the peers do not close theirs
- **THEN** its next socket opens and one of those connections ends in its place, first one whose peer has all the cell sent, so that its open sockets and its connections still closing are never more than its quota; and once cells ended, what they wrote last is still sent, on at most 256 such connections in the whole kernel: past that the domain with the most of them loses one

#### Scenario: Closing connections and other cells' limits
- **WHEN** memory limits set aside all that cells may take, and one of the cells closed many connections through the network card whose peers did not, before or after the limits were set, or ended with them
- **THEN** each other cell still takes all of its limit and the kernel keeps running: those connections give way once memory set aside for a cell is needed, down to 16 in the whole kernel, the domain with the most of them losing one each time

#### Scenario: Closing connections and a child's sockets
- **WHEN** a cell with connections closing gives a child some of its sockets
- **THEN** its connections closing give way, so that the two never hold more than the cell was given

#### Scenario: Card buffers with no memory left
- **WHEN** a cell without a memory limit makes sockets, takes all the memory it can, and then connects them through the network card or sends a first datagram on each
- **THEN** each is refused with `-ENOMEM` and the kernel keeps running

### Requirement: No data crosses cells through memory
Memory given to a cell (a fresh mapping, its heap, the private copy of a
forked page, a resumed page) SHALL hold nothing written by another cell,
and what an ended cell mapped SHALL be mapped for no other cell.

#### Scenario: Recycled frames
- **WHEN** a cell fills 16 MiB with a pattern and exits, then a new cell, a forked child or a resumed cell maps 16 MiB and grows its heap
- **THEN** every byte it reads there is zero

#### Scenario: Shared page made writable
- **WHEN** copies of a forked cell each make a read-only page they share writable with `mprotect` and write to it
- **THEN** each reads back its own write, and the others' pages are unchanged

#### Scenario: After the end
- **WHEN** a cell reads the address where an ended cell had a mapping
- **THEN** it is killed with a fault report

### Requirement: Random bytes are unpredictable
The bytes the kernel gives a cell (`getrandom` and `AT_RANDOM`) SHALL come
from a ChaCha20 generator with fast key erasure, seeded from the CPU's
hardware random source, which enters the kernel only through
`rhizo_hal::Entropy`. When the CPU has no hardware source the kernel SHALL
say at start that `getrandom` is predictable.

#### Scenario: Generator checked against the standard
- **WHEN** the ChaCha20 block function is run on the test vectors of RFC 8439
- **THEN** it produces the RFC's key stream

#### Scenario: Earlier output stays secret
- **WHEN** the state of a generator is read after it answered a request
- **THEN** that state does not produce the bytes already answered

### Requirement: Random streams are private to each cell
Each cell SHALL draw from its own generator. A fork, a copy of a template
and a resumed snapshot SHALL NOT draw what any other cell draws: no
generator state is copied into a child or kept in a snapshot.

#### Scenario: Copies of one cell
- **WHEN** a cell that drew random bytes is forked twice, frozen into a template copied twice, and suspended into a snapshot resumed twice (eagerly and lazily), and each copy then calls `getrandom`
- **THEN** every copy, and every independent cell, draws different bytes

### Requirement: The CPU refuses kernel accesses to cell pages
On CPUs that have them, the kernel SHALL run with SMEP and SMAP (x86_64)
or PAN (AArch64) on, so a kernel load, store or instruction fetch at a
cell's address faults. The kernel SHALL reach cell memory only through
the user-memory copies of `rhizo_cell::memory`, which use the direct map.

#### Scenario: Stray kernel read of a user page
- **WHEN** kernel code reads a page mapped for a cell, by its user address
- **THEN** the CPU raises a permission fault in kernel mode instead of returning the data

#### Scenario: Stray kernel jump into a user page
- **WHEN** kernel code calls a page mapped for a cell
- **THEN** the CPU raises a permission fault on the instruction fetch

### Requirement: A cell's flags never reach kernel code
Flags a cell sets for itself that change how the kernel's code runs
(x86_64 `RFLAGS.DF` and `RFLAGS.AC`) SHALL be cleared on every entry to
the kernel from the cell, by system call, exception or interrupt, and
SHALL be the cell's again when it resumes.

#### Scenario: Interrupted with the direction flag set
- **WHEN** a cell spins with the direction and alignment-check flags set and is interrupted many times, next to other cells
- **THEN** the kernel runs with both clear after every interruption, the cell finds its direction flag as it set it, and the other cells finish with their expected output

### Requirement: Snapshots from outside are contained
Snapshot bytes SHALL be treated as written by anyone: any bytes SHALL be
refused with a format error, or resume into a cell that changes no kernel
memory or kernel page-table entry, maps only user pages below `USER_END`
and never writable and executable at once, keeps only write-or-execute
ranges below `USER_END` and at most 64 of them, starts every thread below
`USER_END`, has files whose every operation answers instead of panicking,
and gives every frame back when it ends.

#### Scenario: Tampered or random snapshot
- **WHEN** a valid snapshot with bytes changed or cut, or random bytes behind a valid header, are read and resumed, with their checksum made right again or not
- **THEN** they are refused, or the resumed cell holds the properties above

### Requirement: A broken device cannot widen what the kernel maps
The kernel SHALL map a virtio-pci structure only inside a memory BAR whose
size is a power of two and whose end does not wrap past the top of the
address space; a function that reports otherwise SHALL be refused, not
followed.

#### Scenario: Changed configuration space
- **WHEN** a virtio network function's configuration space has any dwords changed and any BAR sizes
- **THEN** setting it up does not panic, and every structure it reports lies inside one of its BARs

### Requirement: Counters a cell may read
A cell SHALL be able to read the CPU's counter directly, without a system
call, on every CPU it runs on: the virtual counter and its frequency
(`CNTVCT_EL0`, `CNTFRQ_EL0`) on AArch64 and the time-stamp counter
(`rdtsc`) on x86_64, as on Linux. The physical counter and the timers on
AArch64 SHALL stay the kernel's. The counter is not cell state: it keeps
running while a cell is suspended, as `CLOCK_MONOTONIC` does, and a
resumed or forked cell reads the machine's counter.

#### Scenario: Reading the counter
- **WHEN** a cell reads the counter twice
- **THEN** both readings are nonzero, the second is not smaller, and the cell keeps running

### Requirement: x86_64 cells do not map the kernel
On x86_64 CPUs open to Meltdown (all but AMD, Hygon and Intel CPUs that
report `RDCL_NO`), the tables a cell runs on SHALL map nothing of the
kernel half but the entry pages: entry code, per-CPU data, GDT, TSS, IDT
and trap stacks. The kernel SHALL switch to its own tables on every entry
from a cell and back on every return (KPTI).

#### Scenario: What a cell's tables map
- **WHEN** KPTI is on and the kernel half of a cell's tables is walked
- **THEN** the system-call entry is mapped and executable, and the direct map, the heap, the kernel's code and data and its page tables are not

#### Scenario: Same behavior both ways
- **WHEN** cells make system calls, fault, are forked and switch with KPTI off and then on
- **THEN** they behave the same, and every in-kernel test passes with KPTI on

### Requirement: AArch64 cells cannot reach the kernel half
On AArch64 the kernel SHALL set `TCR_EL1.E0PD1` on every CPU that has
FEAT_E0PD, so cell accesses to the kernel half fault in constant time, and
SHALL say at start when the CPU has neither E0PD nor `CSV3`.

#### Scenario: Kernel address from a cell
- **WHEN** a cell reads a kernel address
- **THEN** it is killed with a fault report naming the address

### Requirement: Memory quota per cell
The host, or a cell's parent within its own budget, SHALL be able to set
how much memory a cell may take (its pages and page tables, and what
requirement "Everything a cell takes is charged" of `cell-hierarchy`
adds). An allocation past it SHALL fail as when memory runs out (`mmap`
and `brk` answer `-ENOMEM`), and SHALL NOT take memory from other cells or
the kernel.

#### Scenario: Hog with a quota
- **WHEN** a cell with an 8 MiB memory quota takes memory until refused, next to a cell without quota that asks for 16 MiB
- **THEN** the first is refused with `-ENOMEM` having taken at most 8 MiB, the other gets all it asked for, and every frame comes back when both end

#### Scenario: Holes of a mapped file count
- **WHEN** a cell with an 8 MiB memory quota maps a one-byte file of its own 1 MiB at a time until refused, next to a cell without quota that asks for 16 MiB
- **THEN** the pages past the file's end count in its quota: it is refused with `-ENOMEM` having taken at most 8 MiB, and the other gets all it asked for

### Requirement: CPU time quota per cell
The host, or a cell's parent within its own budget, SHALL be able to set
how much CPU time a cell may use, its system calls included, counted from
when the quota is set and across suspend and resume. A cell past it SHALL
be ended at the end of the time slice that used it up, with a report in
its output.

#### Scenario: Spinning past its quota
- **WHEN** a cell with a 30 ms CPU quota spins forever next to another cell
- **THEN** it ends with `cell N killed: CPU time quota used up` and the other cell runs to its end

### Requirement: Descriptor and socket quotas per cell
The host, or a cell's parent within its own budget, SHALL be able to set
how many descriptors (at most 1024) and sockets a cell may hold; without a
quota, a cell SHALL hold at most 256 sockets. A new descriptor past the
first SHALL fail with `-EMFILE`, a new socket past the second with
`-ENFILE`, and `getrlimit`/`prlimit64` SHALL report the cell's quotas on
descriptors, memory and CPU time.

#### Scenario: A bounded share of sockets by default
- **WHEN** a cell for which the host set no quota, and its fork, make sockets until refused
- **THEN** each gets 256 sockets then `-ENFILE`, so no cell holds more than an eighth of the kernel's 4096 sockets with the server ends of its own connections

#### Scenario: Opening until refused
- **WHEN** a cell with quotas of 16 descriptors and 3 sockets makes sockets until refused, closes them, then opens files until refused
- **THEN** it gets 3 sockets then `-ENFILE`, 13 files then `-EMFILE`, and `RLIMIT_NOFILE` reads 16

### Requirement: Quotas are cell state
A cell's quotas SHALL travel with it: a fork and a copy of a template SHALL
have the cell's quotas and none of its usage, and a resumed snapshot SHALL
have the cell's quotas and the CPU time it had used.

#### Scenario: Copies keep the quotas
- **WHEN** a cell with descriptor and socket quotas is forked, frozen and copied, and suspended and resumed, and each copy opens until refused
- **THEN** every copy stops at the same quotas as the cell

### Requirement: FP/SIMD registers hold nothing of another thread
While cell code runs, the CPU's FP/SIMD registers SHALL hold only the
running thread's own state or the state a program starts with, never
another thread's or cell's, even before the thread's first FP/SIMD
instruction, so that code run speculatively before an FP/SIMD trap cannot
read them (LazyFP, CVE-2018-3665). This SHALL hold on both
architectures and every CPU, including threads of one cell on several
CPUs.

#### Scenario: Registers after another cell
- **WHEN** a cell fills every FP/SIMD register with its own values and yields, and a cell that never uses FP/SIMD runs next on that CPU
- **THEN** the CPU's FP/SIMD registers, read by the kernel after that cell's turn, hold the initial state

#### Scenario: A hostile reader
- **WHEN** a cell that only reads its FP/SIMD registers (its first FP/SIMD instruction a read) runs many times next to cells and threads holding distinct values in theirs, on 1 and on 4 CPUs
- **THEN** it only ever finds the initial state, and every other cell and thread finds its own values

#### Scenario: Suspends, resumes and forks
- **WHEN** a cell whose threads hold values in their FP/SIMD registers is suspended and resumed (eagerly and lazily, sometimes twice before it runs again) and forked while it runs
- **THEN** it and its forks find their own values, and so does every other cell

### Requirement: x87 pointers hold nothing of another thread
On x86_64, the x87 last-instruction opcode, instruction pointer and data
pointer a cell thread finds SHALL be its own or kernel values, never
another thread's or another cell's, including on CPUs whose `FXRSTOR` does
not load them: AMD and Hygon CPUs without `XSAVEERPTR`, and QEMU's
emulation. The kernel SHALL decide at start whether the CPU needs this,
and SHALL add no work to a thread's FP/SIMD load on a CPU that does not.

#### Scenario: x87 pointers after a switch
- **WHEN** an x87 load runs on a CPU and another thread's FP/SIMD state is then loaded there, and that thread reads its x87 environment
- **THEN** the instruction and data pointers it reads are not those of the earlier load

#### Scenario: Only where needed
- **WHEN** the kernel starts on an x86_64 CPU
- **THEN** it scrubs the x87 pointers before each FP/SIMD load exactly when the CPU is AMD or Hygon without `XSAVEERPTR`, or QEMU's emulation

### Requirement: Write-or-execute pages stay the cell's
Changing a write-or-execute page between writing and running SHALL change
only the cell's own entry: a page whose tables or frame another cell
shares SHALL be changed in tables of the cell's own, and written only in
a frame of its own.

#### Scenario: Code pages after a fork
- **WHEN** copies of a forked cell each rewrite and run the code in a write-or-execute page they share
- **THEN** each runs its own code, and the others' pages are unchanged

### Requirement: Cache maintenance a cell may do
On AArch64 a cell SHALL be able to read `CTR_EL0` and clean and invalidate
caches by address (`DC CVAU`, `IC IVAU`) on its own memory without a
system call, as on Linux, on every CPU it runs on.

#### Scenario: Code made visible by the cell
- **WHEN** a cell writes code and calls GCC's `__clear_cache` on it before running it
- **THEN** the cell keeps running and the code runs

### Requirement: Loaded snapshots claim nothing more
Bytes the host loads SHALL go through that validation, checksum included.
No page of them SHALL refer to a physical frame, and the cell they make
SHALL have no higher quotas than a cell the host starts.

#### Scenario: A page that claims a frame
- **WHEN** an exported snapshot's page record is marked as referring to a frame, its checksum made right
- **THEN** decoding refuses it

#### Scenario: Quotas from a file
- **WHEN** a decoded snapshot's quotas are capped by those of a new cell, or by lower ones
- **THEN** each quota is the lower of the two, and the CPU time used is kept

### Requirement: No cell reads another through shared counters
What the kernel tells a cell about memory (`sysinfo`) and the ephemeral
ports it gives a cell SHALL NOT depend on what other cells allocate or
bind, and no cell SHALL make the kernel drop the kept file pages another
cell maps (findings S24 to S26 in `docs/security.md`). Ports other cells
hold, pages other cells keep in the cache, cell identifiers and errors
from pools all cells share are outside this requirement (change
`add-cell-hierarchy`).

#### Scenario: Free memory
- **WHEN** a cell with a 32 MiB memory quota, a reserved root whose limit the kernel sets aside, reads `sysinfo`, then again while another cell holds 16 MiB
- **THEN** it reads 32 MiB of total memory both times and the same free memory

#### Scenario: Ports
- **WHEN** another cell binds 100 sockets to ephemeral ports and closes them between two binds of a cell to port 0
- **THEN** the cell's two ports are one apart

#### Scenario: Page cache
- **WHEN** a cell takes memory until refused while another cell maps a page of its own file
- **THEN** that page stays kept

### Requirement: No storage channel between domains
Apart from elapsed time, nothing a cell observes SHALL depend on what
cells of another domain do, as long as both domains' roots are reserved.
This covers the results and error codes of system calls, file contents
and names, socket addresses and ports, identifiers, memory figures, and
which calls block.

#### Scenario: Differential colluders
- **WHEN** a receiver cell in one domain runs a fixed probe (allocate to its quota, write files, open sockets, bind and connect loopback ports, take ephemeral ports, connect outside, map file pages, read `sysinfo` and `getpid`, make children), once alone and once while a sender in another domain does each of these as hard as it can
- **THEN** the receiver's output, apart from times, is byte for byte the same both times

### Requirement: Timing channels listed and measured
`docs/security.md` SHALL list every kernel resource shared between
domains with its storage and timing exposure and its mitigation, and
SHALL give the measured bandwidth of a CPU-contention channel between two
domains. No timing channel SHALL carry a handle, a socket or network
reach.

#### Scenario: Measured channel
- **WHEN** the benchmark runs a sender and a receiver in two domains on one CPU
- **THEN** it reports `covert.cpu_bps`, and the inventory in `docs/security.md` cites it

### Requirement: Frames shared across domains stay held
A published template, the only kind whose copies live in more than one
domain, SHALL keep its references to its frames after it is dropped,
until its last copy ends, so that whether a cell's write to a shared
page copies it never depends on another domain.

#### Scenario: Template dropped under two domains
- **WHEN** two domains run copies of one published template, the template is dropped, and one domain's copies end
- **THEN** each write of the other domain's copies to a page they shared still makes a private copy

### Requirement: File pages kept per domain
Pages of mapped files SHALL be shared only between cells of one domain,
except pages of public objects: the page cache SHALL be keyed by domain
(or public) and by contents, bounded and emptied per domain, and charged
to the domain's root; public pages SHALL be loaded when published and
never evicted while published or mapped.

#### Scenario: Flushing another domain
- **WHEN** a cell maps more file pages than its domain may keep, while a cell of another domain maps a library page again and again
- **THEN** the second cell's mappings stay cache hits, and its page is never copied again

### Requirement: Exclusive CPU sets per domain
The host MAY give a root an exclusive set of CPUs: the cells of its domain
SHALL then run only on those CPUs and no other cell SHALL run there, so
CPU scheduling and core-private caches are not shared with other
domains. The boot CPU SHALL never be exclusive, and the sets of all roots
SHALL leave at least one CPU shared.

#### Scenario: Contention channel closed
- **WHEN** a sender and a receiver of the CPU-contention channel run in two domains with exclusive sets of one CPU each
- **THEN** `covert.cpu_bps` with sets is reported next to the figure without, and the receiver's timings do not follow the sender's bits

### Requirement: Pipes count
A cell's memory quota SHALL count each pipe it holds at its 64 KiB
capacity, from `pipe2` to the close of its last end, and a pipe past it
SHALL fail with `-ENOMEM`.

#### Scenario: Pipes until refused
- **WHEN** a cell with an 8 MiB memory quota makes pipes holding 64 KiB each until refused
- **THEN** `pipe2` fails with `-ENOMEM`, and the kernel's free memory drops by at most 9 MiB

### Requirement: Mapped file pages stay within the domain's kept pages
The page cache SHALL keep a domain's file page while a cell maps it, so
the pages a domain's cells map from the cache never exceed the pages kept
for that domain; a file page with no room SHALL be the cell's own copy,
counted in its quota. A page kept SHALL take its frame only: once no file
holds the bytes it was filled from, the kernel keeps no other copy of them.

#### Scenario: New file contents mapped without end
- **WHEN** a cell with an 8 MiB memory quota, in a domain that keeps 64 file pages, writes new contents into a 64 KiB file and maps them, 1024 times or until refused, keeping every mapping
- **THEN** the kernel's free memory drops by at most 8 MiB, 64 pages and 1 MiB, and every frame comes back when it ends

#### Scenario: Old contents of a file mapped
- **WHEN** the same cell runs in a domain that keeps 1024 file pages
- **THEN** the kernel's free memory drops by at most 8 MiB, 1024 pages and 1 MiB, though the file no longer holds the contents of the pages kept

#### Scenario: A file written after a map
- **WHEN** a cell maps a page of a file, writes to the file in any way (part of the page, all of it, a cut inside it) and maps the page again
- **THEN** the new mapping has the new bytes and the first one keeps the old ones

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

### Requirement: No descriptor table in a cell's memory
On x86_64 no CPU that runs cells SHALL read a descriptor from memory a cell
can map, whether or not it has SMAP: its GDT, IDT and TSS SHALL be the
kernel's, and it SHALL have no local descriptor table.

#### Scenario: A segment of the cell's own
- **WHEN** cells on every CPU, without SMAP and SMEP, ask for memory at 0x1000 and load in FS or GS the segment described there through the local descriptor table
- **THEN** the memory is refused, and every one of them ends as for any fault

### Requirement: Socket numbers are the cell's own
The inode number a cell reads for a socket (`fstat`, `newfstatat`,
`statx`) SHALL NOT depend on the sockets of other cells. It SHALL be the
same through every duplicate of the descriptor and after a resume, and
differ between two open sockets of the cell.

#### Scenario: Sockets of another domain
- **WHEN** a cell opens two sockets and reads the number of each with `fstat` and `statx`, once alone and once while a cell of another domain opens sockets and keeps them, before the first or between the two
- **THEN** it reads the same numbers both times

#### Scenario: Duplicate
- **WHEN** a cell duplicates a socket's descriptor
- **THEN** both descriptors report one number, and another socket of the cell reports another

### Requirement: A cell loads only the kernel's segments
On x86_64 a cell SHALL load in a segment register only null and the user
segments of the kernel's descriptor table, which all start at 0. Loading
any other selector SHALL end the cell as any fault does.

#### Scenario: Every selector
- **WHEN** cells load each selector of the kernel's table, and past its end, in FS and GS
- **THEN** only null and the user segments load, FS then starts at 0 or at the cell's thread pointer and GS at 0, and every other selector ends its cell

### Requirement: CPU state is the kernel's own
Every CPU SHALL run cells with control registers whose every bit the kernel
chose: `CR0`, `CR4` and `EFER` on x86_64 and `SCTLR_EL1` on AArch64 SHALL
hold no bit left by the VMM or by reset. On x86_64 there SHALL be no way
into the kernel but its own gates and `SYSCALL`, and a cell SHALL NOT read,
on a CPU with UMIP, where the kernel's descriptor tables are or which CPU
runs it from them.

#### Scenario: Registers read back
- **WHEN** the control registers of every CPU are read after it started
- **THEN** each holds the kernel's value, with the features that CPU has, and `SYSENTER_CS` and `CSTAR` hold 0

#### Scenario: Descriptor tables asked for
- **WHEN** cells run `SGDT`, `SIDT`, `SLDT`, `STR` and `SMSW` on a CPU with UMIP
- **THEN** each of them ends as for any fault

### Requirement: The lowest addresses hold nothing
No cell SHALL have memory below 64 KiB: not through a system call, an
executable, an interpreter or a snapshot.

#### Scenario: Calls
- **WHEN** a cell asks for anonymous memory, a file or a reservation below 64 KiB with `MAP_FIXED`, or changes the protection of addresses there
- **THEN** nothing is mapped there

#### Scenario: An executable linked there
- **WHEN** a cell is started from an executable with a segment below 64 KiB
- **THEN** it is not started

#### Scenario: A snapshot whose next mapping would land there
- **WHEN** a snapshot whose heap starts at address 0, or whose next mapping would, is loaded
- **THEN** it is refused with a format error, and no cell exists

### Requirement: Captured output leaves the kernel memory
The captured output of all cells together SHALL leave the kernel at least
a quarter of the memory it keeps for itself, and what a cell prints past
its first 4 KiB at least half of it. Output past these bounds is not
captured but counted; the cell's call succeeds as if it were captured. Memory that a report to
the balloon device holds SHALL be waited for, as for a cell's frame, before
output is given up.

#### Scenario: Loud cells with no memory left
- **WHEN** a cell takes all the memory it can, and 24 others print 1 MiB each and stay
- **THEN** the kernel can still take 2 MiB for its own tables, and all that a cell that prints little after them printed is captured

#### Scenario: A cell prints while blocks are under report
- **WHEN** a cell prints while a report of free blocks holds the memory its capture needs
- **THEN** what it printed is captured once blocks are back

#### Scenario: More than the kernel keeps
- **WHEN** a cell prints 64 KiB more than the 1 MiB the kernel keeps of it, and its output is then taken
- **THEN** what is taken says how many bytes are missing, and the next take says none

### Requirement: Devices hand back only what they hold
A virtio driver SHALL take a used entry only if it names the first
descriptor of a buffer offered to that queue and not handed back since.
Any other entry SHALL free no buffer, deliver no bytes and answer no
request. The network card, control channel and balloon drivers SHALL pass
over it; the disk driver SHALL give the device up.

#### Scenario: Transmit buffer still in use
- **WHEN** every transmit buffer is with the device and it writes used entries that name none of them
- **THEN** no further frame is accepted, and none is written over one the device holds

#### Scenario: Receive queue
- **WHEN** a device writes used entries with numbers out of range, or in the middle of a chain, between two frames
- **THEN** the driver hands on the two frames and nothing else

#### Scenario: Free page report
- **WHEN** a report is with the device and the device writes a used entry that names another descriptor
- **THEN** the report counts as not answered, and its blocks are not handed out

### Requirement: Stores from outside are contained
The kernel SHALL check every value it reads from a store before using it
and SHALL refuse, whole and with the reason, a volume that breaks its
format, taking no more memory than the volume sets aside. Whatever a
store holds, the kernel SHALL NOT panic, SHALL NOT reach outside the
volume's region, and SHALL keep other volumes usable.

#### Scenario: Forged store
- **WHEN** any bytes of a store are changed and its checksums made right again
- **THEN** each volume is refused or attaches as a tree whose files hold only blocks of its own region, each block in one file

### Requirement: Volumes of other domains are out of reach
Apart from elapsed time, nothing a cell observes SHALL depend on what
another domain does with volumes the cell does not hold. Data of a
removed file or volume SHALL NOT be readable by any cell.

#### Scenario: Colluders on two volumes
- **WHEN** a receiver fills, lists and reads its volume, once alone and once while a sender in another domain fills, empties and syncs its own as hard as it can
- **THEN** the receiver's output, apart from times, is the same both times

#### Scenario: Reused region
- **WHEN** a volume full of a secret is removed, another of the same size is created, and a cell extends a file in it without writing
- **THEN** the cell reads zeros

### Requirement: One volume cannot take the disk
Requests of one volume SHALL NOT keep those of another from the device:
every volume with requests waiting SHALL get its turn.

#### Scenario: fsync storm
- **WHEN** a cell with 32 threads calls `fsync` without pause on one volume while another cell reads another volume
- **THEN** the second cell's reads all complete
