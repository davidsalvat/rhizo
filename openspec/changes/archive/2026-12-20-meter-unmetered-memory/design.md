# Design

## D0. Measured: three paths no quota counted

Hostile tests were added to the in-kernel area `quotas`, each driving a
new mode of the `hog` cell. Each test measures the frame allocator's free
bytes (`memory::free_bytes`) from just before the path until the cell
says `exhausted`, and allows the cell's quota plus 1 MiB of slack (page
tables, records). These are the results on main (x86_64 `qemu-microvm`,
before this change):

| Test | Cell | Quota | Taken | Allowed |
|---|---|---|---|---|
| `pipes_count` | `hog pipes`: 510 pipes, 64 KiB each | 8 MiB | 33,837,056 B (32.3 MiB) | 9 MiB |
| `kept_file_pages_count` | `hog cache`: 1024 mappings of new contents of a 64 KiB file; 64 pages kept per domain | 8 MiB | 67,903,488 B (64.8 MiB) | 9.25 MiB |
| (not kept, D1) | a fork of a cell that took 24 MiB rewrites it, then takes all it can | 32 MiB | 58,691,584 B (56 MiB) | 33 MiB |

After this change the first two pass on both architectures. Each cell
stops at its quota (D2, D3), with every frame back once it ends. The
third is left as it is (D1), and its test is not part of the change.

## D1. Copy-on-write copies: left as they are

A copy-on-write fault takes its copy from `KernelFrames`, outside the
writer's meter, and the shared reference it drops credits the writer
(design D1 of `add-cell-quotas`): one frame uncharged, one credited, so a
fork's count after the fault is right only if it was charged for the
frame it shared, and it was not (a fork starts at zero, spec `isolation`,
"Quotas are cell state"). The fork can therefore take its whole quota on
top of what it rewrote: in D0, 24 MiB rewritten plus 32 MiB taken.

**Tried: charge the copy to the writer.** The copy went through the
writer's `Metered` frames (refused at its limit, from what its limit set
aside), and a reference to a frame another holder keeps credited nothing
(only freeing the frame did), as Linux memory cgroups charge a page: to
whoever first touched it, the copy to the writer. That stopped the fork
of D0 at 32 MiB. It also made the parent pay twice: its own frames stay
counted while a fork holds them, and its own writes after the fork are
copies charged again, never credited. A parent at its limit that forks
is killed at its next write. `differential_colluders` (area
`collusion`, `ktest-smp`) does exactly that: a sender at its 12 MiB
limit is forked, and the fork's parent died of a permission fault, so
the test failed.

**What a correct count needs.** Either an owner per frame (rejected by
`add-cell-quotas` D1 at 4 bytes per frame), or charging a fork at birth
for what it shares (its parent's count, or a template's for a copy of
one), with the old credit rule kept. The second changes the spec ("a
fork has none of its usage") and needs a template's count kept beside
it in the host (`Host`, a hotspot), so it is a change of its own (D5).
The bound that holds today: a fork rewrites at most what its parent
held, which the parent's quota bounded.

## D2. Pipes count their capacity

A pipe is counted like a socket. `rhizo_fs::Tables` keeps `pipes`, the
pipe objects alive:

- it is incremented when one is made (`pipe2` or the host's input) and
  decremented when its last end closes;
- it is recomputed on decode, and a fork starts with its parent's.

`rhizo-abi` adds `pipes * PIPE_BYTES` (`PIPE_BYTES` = `PIPE_CAP`, 64
KiB, the most a pipe buffers) to what the cell's files hold
(`Context::held`). `pipe2` stores `PIPE_BYTES` before making the pipe and
settles after, as a socket's descriptor does. Past the limit it answers
`ENOMEM` before making anything. Linux charges a pipe's buffer to its
memory cgroup as kernel memory and refuses with `ENFILE` past the user
pipe limit. `ENOMEM` is what every other kernel memory refusal of a cell
here answers.

Counting the capacity at `pipe2`, not the bytes written, keeps pipe
reads and writes free of meter work: `cell.pipe_rtt_insns` does not
move. A cell's pipes are bounded by its descriptors (1024, so 512
pipes, 32 MiB). With a memory limit they are now bounded by that limit
too.

**Forks and the host's input.** A fork inherits its parent's pipes
uncounted, as it inherits its files and sockets. Closing one is credited
only up to what the fork's own calls charged (`Meter::credit`). The
host's input pipe, made before the cell runs, is counted the same way.

## D3. A domain's kept pages include the ones its cells map

Phase 1 left the page cache's frames outside every count: they are the
kernel's, kept per domain (65,536 pages) and dropped under memory
pressure. That holds for a page nobody maps. It did not hold for mapped
pages:

- a full domain made room by dropping its pages that no file held any
  more, mapped or not;
- `trim` did the same under memory pressure;
- the frame stayed with the mapping, now counted by nobody;
- a cell that rewrote a file and mapped it again filled the cache again.

So the frames a domain held this way had no bound. In D0, 1024 mappings
went through a 64-page cache.

Two changes:

- **A kept page stays while a cell maps it.** `PageCache::room` drops a
  page only if no file holds it *and* no cell maps it (its frame is not
  shared), and `trim` drops only pages no cell maps. The frames a
  domain's cells map from the cache are then at most the domain's limit
  of kept pages, at every moment. A page with no room is the cell's own
  copy, counted in its quota, which is what stops `hog cache` at 8 MiB.
- **A frame the cache filled never credits a cell.** `Refs::kept` used
  to be cleared when the cache let the frame go. A cell that still
  mapped it was then credited for a frame it was never charged for,
  which let it take one more. The mark now stays until the frame is
  freed, and goes with it (it stayed on a freed frame before, and so on
  whatever the frame held next). `keep` gives the frame its slot in the reference counts, so
  only frames that ever had references are looked up when freed, and
  the fast path of a cell's own frames is unchanged.

What this does not do is charge a domain's kept pages to its root. Every
cell of the domain shares those frames, and no root's meter can be
reached from another cell's fault safely: meters are per cell and not
atomic. A domain's kept pages stay the kernel's, outside every
reservation, at most 256 MiB per domain, and the unmapped ones are given
back under pressure (D5).

## D4. Cost

`cargo xtask bench --icount-only`, one run each on main (`0a58d9d`) and
on this change:

| Metric | x86_64 main | x86_64 change | AArch64 main | AArch64 change |
|---|---|---|---|---|
| `cell.cow_fault_insns` | 1,072 | 1,057 | 1,088 | 1,072 |
| `cell.fork_insns` | 3,049 | 3,049 | 3,008 | 3,008 |
| `cell.fork_touch_insns` | 6,832,719 | 6,832,785 | 8,526,752 | 8,526,736 |
| `cell.pipe_rtt_insns` | 1,664 | 1,664 | 1,501 | 1,501 |
| `cell.spawn_insns` | 8,303 | 8,310 | 6,037 | 6,037 |
| `cell.syscall_insns` | 335 | 335 | 279 | 279 |
| `workload.warm_insns` | 66,833 | 66,782 | 64,986 | 65,382 (+0.6 %) |

Notes on the table:

- **Freeing frames costs less.** `drop_ref` lost its two flags, so
  `breakdown.cell_loop.frames_insns` drops 3.5 % and 2.2 %, and the
  copy-on-write fault 15 and 16 instructions.
- **Pipes.** Pipe reads and writes do not touch the meter; `pipe2` pays
  one store and one settle, as a socket does.
- **The gate.** `cargo xtask bench --from <it> --check --env ci` passes
  on both architectures. Only the workloads not embedded locally
  (CPython, MicroPython) are reported as not measured.

## D5. Left open

- **Copy-on-write copies** (D1). A fork's copies of what it shares stay
  uncounted, at most what its parent held. Counting them needs a fork
  charged at birth for what it shares, a change of the spec and of the
  host's templates of its own.
- **Pages of a loaded image a cell still maps once the image cache
  dropped them.** They credit the cell when it gives them back, as
  before. Images are loaded by the host, so a cell cannot repeat this.
- **A domain's kept pages are not charged to the domain** (D3). Bounding
  them by the domain root's memory limit, instead of 65,536 pages, is a
  smaller step a later change can take.
