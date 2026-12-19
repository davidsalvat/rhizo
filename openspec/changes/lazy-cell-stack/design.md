# Design

## Context

`rhizo_cell::elf::build_stack` mapped 16 pages below `STACK_TOP`
(`STACK_PAGES`), zeroed each, then wrote the initial stack (16 random
bytes, the strings, then `argc`, `argv`, `envp` and the auxiliary vector)
into the top of them. A program with short arguments writes a few hundred
bytes: one page. The other fifteen were allocated, zeroed, mapped and
charged at spawn, freed at the end, and carried by every snapshot.

The stack already grows on demand (design D5 of `add-cpython`, spec
`linux-abi`, *A stack that grows*): `rhizo_cell::space::grow_stack` maps a
zeroed, writable page for a fault, or a system call's write, on an
unmapped address within 8 MiB below `STACK_TOP`, through the faulting
cell's metered frames. Nothing but `build_stack` relied on the fifteen
eager pages: no other code names `STACK_PAGES`.

Measured before the change, in retired instructions under `-icount`
(`cargo xtask bench --icount-only`, x86_64 `qemu-microvm`, AArch64
`qemu-virt`, on `f6e813f`):

| Figure | x86_64 | AArch64 |
|---|---|---|
| `cell.spawn_insns` | 20,435 | 13,020 |
| `cell.run_insns` | 72,419 | 80,660 |
| `cell.fork_insns` | 3,057 | 3,024 |
| `cell.spawn_from_template_insns` | 3,025 | 2,992 |
| `cell.resume_insns` | 3,734 | 5,303 |
| `cell.resume_eager_insns` | 1,098,213 | 1,365,365 |

## Decisions

### D1. Lay the initial stack out first, then map exactly its pages

`build_stack` now computes where everything goes before it maps a page:
the strings' total size (the random bytes, each string and its NUL), the
number of words (`argc`, `argv`, its NULL, `envp`, its NULL, the auxiliary
pairs, filtered as before), and from them the 16-byte aligned initial
stack pointer. It then maps and zeroes the pages from the one holding that
pointer up to `STACK_TOP`, from the top down, keeps their frames, and
writes through the frames as before (no table walk per write). The words
and strings it writes, and their addresses, are the same as before:
`AT_RANDOM` names `STACK_TOP - 16`, where the random bytes have always
gone.

The limit on what the initial stack may take does not change: 16 pages
(64 KiB), now `STACK_ARGS_PAGES`, the name saying what it bounds. Linux
allows a quarter of `RLIMIT_STACK`; raising the limit is a behaviour
change nobody asked for, so the stricter reading keeps it. What does not
fit is refused (`ElfError::OutOfMemory`, as before) before any page is
mapped or charged, where before fifteen pages were mapped first and freed
by the caller's teardown. The 64-string limit stays too.

Below the mapped pages, the stack is the stack-growth region it already
was: the first touch maps a zeroed page. Zeroing at fault time is the same
zeroing spawn did, so a program sees the same zeros.

Rejected: mapping the top page only and letting the initial stack fault in
the rest while it is written. `build_stack` writes through frames, not
through the cell's tables, and runs before the cell has a meter of its
own; going through the fault path there would add a table walk per write
for nothing.

### D2. Accounting and quotas

Every stack page is still a frame of the cell, charged to the cell's
meter, only later:

- At spawn, `build_stack` takes its frames through the same
  `cell_frames(&used)` allocator as before, so the pages it maps are in
  the count the cell starts with (`Host::spawn_with_env` copies it into
  the cell's meter).
- A page faulted in later goes through `kernel::cell::fault::grow_stack`
  with `cell_frames(&live.frames)`: the meter of the cell that faults. In
  a fork, a template copy or a resumed cell, that is the copy's own meter:
  the page is the copy's own frame, in tables made private to it (D3), so
  it is charged to the copy and never to the cell it came from. A system
  call writing into untouched stack (`getcwd` into a buffer, say) goes
  through the pager, which calls the same function with the same meter.
- The room check is unchanged: a cell with a memory quota may grow while
  its meter is under its limit (the reserve set aside for its domain
  covers it, design D4 of `add-cell-hierarchy`); a cell without one draws
  on the kernel's free memory (`cells_may_take`), as any of its other
  pages do.

What changes for a cell under a quota is when the stack counts: fifteen
pages less at spawn, a page more at each first touch. A cell that fit its
quota only because the eager pages were already there now meets the limit
on a stack fault, and a fault that cannot be resolved ends the cell with
a fault report, as Linux sends `SIGSEGV` when the stack cannot grow. A
cell that touches all sixteen pages ends with exactly the charge it had
before; every other cell is charged less. No quota test assumed the
fifteen pages: `cargo xtask test` passes unchanged.

### D3. Growing a stack whose tables are shared takes `SHARING`

A copy of a cell (fork, template) shares its parent's page tables until
it changes them (`rhizo_mm::cow`). Growing the stack maps a page, so
`space::map_anonymous` first makes the tables on the way private
(`unshare_path`), changing reference counts of tables other cells reach.
Design D6 of `add-smp-scheduling` requires such changes to happen under
`SHARING` when the cell shares. The copy-on-write and write-or-execute
fault paths took it; the stack-growth fault path of a cell's own code (in
`slice.rs` and, for threads on several CPUs, `gang.rs`) did not, which
was latent while only deep programs grew their stacks. With lazy stacks
every copy whose parent had not touched a page grows it, so both call
sites now run `grow_stack` under `sharing(live.shares, ..)`. A system
call's growth already ran under it (the whole call does). A cell that
shares nothing never takes the lock, so the path costs nothing more for
it.

### D4. Fork, suspend, resume and snapshots of a partly mapped stack

Nothing in the snapshot format, fork or resume names stack pages:

- **Snapshots** capture the pages mapped in the cell's tables. A partly
  mapped stack is fewer pages; restoring maps back exactly those, and the
  pages below grow on demand in the resumed cell, as in the original. The
  format and `rhizo-snapshot` do not change; snapshots taken before this
  change (with sixteen pages) restore as they did.
- **Lazy resume** keeps a snapshot's pages pending, unmapped, until
  touched. A missing-page fault first asks the pending pages (both fault
  paths and the system-call pager try `lazy.page_in` before `grow_stack`),
  so a stack page the snapshot holds always comes back with its contents,
  never as a fresh zero page; `grow_stack` also refuses a page that is
  already mapped.
- **Fork and templates** share the parent's tables copy-on-write. A page
  mapped in the parent is shared and copied on first write, as before; a
  page not mapped in the parent is not mapped in the copy either, and
  each copy grows its own (D2, D3).

The in-kernel test `deep_stack_after_spawn_grows_through_forks_and_resumes`
checks all of these on both architectures, on 1 and 4 CPUs: the new
`deep` cell fills 48 frames of 1 KiB after its spawn (pages grown below
the first), pauses in a sleep, and is forked twice, frozen and copied,
suspended and resumed eagerly and lazily, and suspended to bytes and
loaded; the original and every copy then fill 512 more frames below,
check every frame on the way back and exit with 0, and every frame
returns once the host is gone.

### D5. Tests

- Host (`rhizo-cell`): the initial stack of a short program maps only the
  top page; one that spans two pages maps exactly two, zeroed below the
  stack pointer; one too large is refused with no page mapped; and a
  property test over random `argv` and `envp` (up to 108 KiB) checks that
  exactly the pages from the stack pointer's to the top are mapped, that
  every string and pointer reads back, or that the spawn is refused with
  nothing mapped.
- In-kernel (`kernel/src/tests/stack.rs`): frames charged at spawn grow
  by exactly one and two with arguments that end one and two pages lower
  (before the change every spawn was charged 19 frames whatever its
  arguments: the test fails on that code, `frames charged at spawn:
  [19, 19, 19]`), and D4's test. Both wait only on explicit signals: the
  spawned cells are never stepped, and `deep` is run to its printed pause
  with `run_to_pause(.., Pause::Waits)`.
- `deep` is in `cells/expected.rs`, so it is also run natively on Linux
  by the differential check.

### D6. Benchmarks and memory

No new metric: `cell.spawn_insns` and `cell.spawn_us` measure the spawn,
`cell.run_insns` spawn to teardown, and the density figures the memory.
After the change, same runs as *Context*:

| Figure | x86_64 before | after | AArch64 before | after |
|---|---|---|---|---|
| `cell.spawn_insns` | 20,435 | 9,384 (-54.1 %) | 13,020 | 7,010 (-46.2 %) |
| `cell.run_insns` | 72,419 | 60,026 (-17.1 %) | 80,660 | 73,255 (-9.2 %) |
| `cell.fork_insns` | 3,057 | 3,057 | 3,024 | 3,024 |
| `cell.spawn_from_template_insns` | 3,025 | 3,025 | 2,992 | 2,992 |
| `cell.resume_insns` | 3,734 | 3,726 | 5,303 | 5,305 |
| `cell.resume_eager_insns` | 1,098,213 | 1,070,812 (-2.5 %) | 1,365,365 | 1,332,604 (-2.4 %) |
| `cell.tcp_resume_insns` | 52,915 | 50,392 (-4.8 %) | 54,609 | 51,707 (-5.3 %) |
| `workload.warm_insns` | 67,892 | 66,803 (-1.6 %) | 66,019 | 64,961 (-1.6 %) |

Spawn saves more than the estimated 40 %: besides allocating, zeroing and
mapping fifteen pages, it no longer charges them. `cell.run_insns`
falls by 1,342 (x86_64) and 1,404 (AArch64) instructions more than spawn
alone: the teardown frees fifteen pages fewer, and `hello` takes no stack
fault that would eat that back. Before the change a spawned `deep` was
charged 19 frames on x86_64 (its tables and sixteen stack pages; its
image is kept loaded and shared); now fifteen fewer. Fork and template copies do not change: they copy no page.
Resume and suspend get cheaper by the pages a snapshot no longer holds.
No instruction metric grows beyond noise on either architecture (the
largest increase, AArch64 `breakdown.fork_touch.syscall_insns`, is 16
instructions, +1.8 %, within the 2 % gate).

Memory per cell:

- **Held at spawn**: fifteen frames (60 KiB) less for a program with
  short arguments; the page tables are the same (all sixteen pages share
  one last-level table).
- **`cell.idle_bytes`** (1000 forks of a frozen `idle` running into their
  sleep): 21,700 bytes before and after (x86_64, measured locally on
  QEMU `microvm` without KVM; deterministic). The template now holds one
  stack page instead of sixteen, but the template is not counted; each
  copy writes only into the page it shares and copies it, as before.
- **`cell.suspended_bytes`** (an idle cell's snapshot): 67,183 to 5,383
  bytes (-92 %, same runs): the fifteen zero pages it no longer holds.
  Every suspended idle cell, and every snapshot exported to bytes, is
  60 KiB smaller.

`bench/baseline.json` goes down to the CI figures of this pull request for
the metrics that improve, and no baseline goes up. The instruction counts
come from the pull request's two gates: x86_64 `cell.spawn_insns` 9,384,
`cell.run_insns` 60,026, `cell.resume_insns` 3,726,
`cell.resume_eager_insns`, `cell.resume_touch_insns`,
`cell.suspend_insns`, `cell.tcp_resume_insns`, `workload.warm_insns`,
and a few others lower by less than 1 %; AArch64 `cell.spawn_insns` 6,976,
`cell.run_insns` 73,152, `workload.warm_insns` and the `cell_loop`
breakdown. `cell.suspended_bytes` becomes 5,383, from a run of the
`bench` workflow on the branch (the same figure as the local run; it is
deterministic). On that run `cell.spawn_us` was 0.83 us on every VMM,
against baselines of about 2.45 us; the timing baselines stay as they are,
since one run on a shared runner is not a baseline. `cell.idle_bytes` did
not change with this change and keeps its baseline.

## Risks

- A program whose stack use crosses many pages takes one fault per page
  where it used to find fifteen mapped: about a page fault's cost each
  (the same path `libc_deep_stack` and CPython already take). The
  workloads measured (`workload.cold_insns`, glibc start-up included) get
  no slower.
- A cell under a tight memory quota now meets it on a stack fault rather
  than at spawn (D2).
