# Design

## D1: 64 KiB, as Linux distributions

`USER_START` is `0x1_0000`, the `vm.mmap_min_addr` common in Linux
distributions, so programs already run without the memory below it. The linkers place executables at `0x40_0000`, far above, and
position-independent ones go to `PIE_BASE`.

The limit is a constant, not an option: no program here needs less.

## D2: What each way in answers

| Way in | Below 64 KiB |
|---|---|
| `mmap` with `MAP_FIXED`, anonymous, of a file or with `PROT_NONE` | `EPERM`, as Linux gives a process without `CAP_SYS_RAWIO`; nothing already mapped in the range goes. A bad alignment, length or descriptor keeps its own error, which is found first |
| `mmap` without it | the address is a hint the kernel never follows: mapped elsewhere, as before |
| `mprotect` | `ENOMEM` as before: nothing is mapped or reserved there |
| An executable with a segment there | not started: `BadSegment`, as for a segment past the cell's addresses; a cell that asks for it as a child gets `ENOEXEC` |
| A snapshot with a page there | not loaded: `BadPage` |
| A snapshot with a write-or-execute or wipe range there | not loaded: `BadRanges`, `BadTree` |
| A snapshot whose heap or mapping cursor would lead there | not loaded: `BadState` (D3) |

`munmap` there still answers 0: it takes nothing away.

## D3: The heap and the mapping cursor of a snapshot

`brk` maps from the cell's `brk` up, and `mmap` from `mmap_next`. Both are the
kernel's own numbers while a cell runs, so neither call looks at them again; a
file may hold any. They are checked once, at load, against what a cell of this
kernel can have:

- `USER_START <= brk_start <= brk <= USER_END`, and `brk` past `MMAP_BASE` only
  where the program ends there and never moved it, since `brk` refuses to go
  beyond;
- `MMAP_BASE <= mmap_next <= KV_BASE`: no mapping moves the cursor past there,
  and an interpreter that would reach there is not started. Higher, `mmap`
  would answer `ENOMEM`, but `mprotect` takes every hole below the cursor as
  reserved and backs it: in the KV range too, where the cell's next suspend
  puts its model state.

At their last values the calls map nothing: `mmap` and `mprotect` answer
`ENOMEM`, and `brk` leaves the heap where it is.

Checking in the calls instead would cost each of them for a value only a file
can bring.

**A cell saved with memory below 64 KiB no longer loads.** An older kernel let
`mmap` place memory from 4 KiB up, so such a file can exist, though only from a
program that asked for those addresses. There is no upgrade: dropping the pages
would give back a cell without memory it had, and it would fail later and
elsewhere.

## D4: Every address a snapshot carries

A bundle's members, a delta and the previous version all go through
`Snapshot::from_bytes_on`, so each check is in one place.

| Address | At load |
|---|---|
| Page records | checked: aligned, in order, from `USER_START` to `USER_END` (the start is new); those in the KV range are dropped before the cell exists |
| Write-or-execute ranges | checked: from `USER_START` to `USER_END`, and now not in the KV range, whose holes a first touch would back |
| Wipe ranges | the same check |
| `brk_start`, `brk`, `mmap_next` | checked, new (D3) |
| Program counter; thread pointer on x86_64 | checked: below `USER_END`, or the kernel itself would fault entering the cell |
| Signal handler and restorer, alternate stack | checked: below `USER_END`, as the system calls do |
| Futex address of a wait | checked: aligned and below `USER_END`. It is only compared |
| Stack pointer, general registers; thread pointer on AArch64 | not checked: a cell sets them to anything with no system call, so the kernel already takes any value. It reaches memory from them only as below |
| `clear_tid`; the `siginfo` address of a `sigtimedwait` | not checked: any value is one a system call takes. The kernel writes there through the cell's page table, only to pages the cell may write and never past `USER_END`; a bad one is an error to the cell |

Not in a snapshot: the bounds of the stack, which are constants
(`STACK_TOP`, `STACK_LIMIT`), so none can be forged and a page there is the
stack's; the robust list, whose call answers 0 and keeps nothing; and the
AArch64 return page of signal handlers, at `USER_END`, which is never saved and
which a page record cannot name.

A page record may still lie where a cursor will go. The next `brk` or `mmap`
then fails, as over any page the cell has: the kernel never replaces one unless
`MAP_FIXED` asks for it.

## D5: Tests

Host tests: every row of D2, and the heap and cursor values of D3 on both sides
of each limit, alone and in a bundle. The property test that resumes tampered snapshots also asserts
that no page and no range lies below `USER_START`.

`a_cell_has_no_descriptor_table` had its cell write a segment descriptor at
0x1000, which is what this change refuses. The cell now asserts the refusal and
loads the segment all the same, which must still end it. It no longer tells the
floor from the empty local descriptor table, as either ends it;
`no_cpu_has_a_local_descriptor_table` asks each CPU for that table, and so
holds that half alone.

The calls' tests run against page tables in the host's fake memory, not in a VM:
nothing here depends on the architecture.
