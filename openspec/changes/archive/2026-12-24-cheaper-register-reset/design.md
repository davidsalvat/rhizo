# Design

## D1. What is reset, and when

On a change of cell the kernel now does the least that keeps the guarantee
of `reset-user-registers`:

- **Selectors.** It reads DS, ES, FS and GS, and loads null in all four if
  any is not exactly 0. Selectors 1, 2 and 3 are null too, but a cell could
  read them back.
- **FS base.** It writes the base if the thread pointer differs from the
  last one written, as always, or if it is not 0.

The second rule rests on one property: **a cell can leave the FS base only
as the kernel wrote it, or at 0.** Ring 3 changes the base only by loading
FS, since `WRFSBASE` faults. It can load null, which clears the base or
keeps it, and segments whose descriptor the kernel gives it, all of which
start at 0. So if the last pointer written and the next are both 0, the
base is 0. If they are the same and not 0, the base may be 0 with nothing
to see in the selector, so it is written.

The user GS base is always 0 by the same property: a cell has no way to set
one of its own (`ARCH_SET_GS` is refused and `WRGSBASE` faults), and each CPU
writes 0 as it starts.

What holds the property up:

| Way to another base | Closed by |
|---|---|
| A segment of the GDT that starts elsewhere | a compile-time check over `GDT` |
| Any selector, FS and GS | `a_cell_moves_no_segment`, every selector to past the end of the GDT |
| A descriptor table of the cell's own | change `null-local-table` |
| `WRFSBASE`, `WRGSBASE` | `registers_the_kernel_does_not_switch_trap` |

## D2. What each part costs

Medians of `cell.switch_ns` in ns on Firecracker, all variants in one
kernel and one boot. The other three VMMs agree within 7 ns.

| On a change of cell | Xeon 6973P-C | EPYC 9V45 | EPYC 9V74 | EPYC 7763 |
|---|---:|---:|---:|---:|
| Nothing (before `reset-user-registers`) | 204 | 160 | 142 | 180 |
| All of `reset-user-registers` | 278 | 346 | 358 | 474 |
| Null in DS, ES, FS | 206 | 280 | 281 | 348 |
| Two `SWAPGS` | 206 | 161 | 157 | 197 |
| Two `SWAPGS` and null in GS between | 211 | 201 | 203 | 252 |
| `WRMSR` of the FS base | 267 | 184 | 167 | 240 |
| The four reads and their test | 205 | 162 | 143 | 181 |

This corrects two statements of `reset-user-registers`. Null loads are not
"a few cycles each": on these EPYC three of them cost 120 to 170 ns. And
AMD CPUs do not all keep the base on a null load: these three cleared it,
as the Xeon did. Nothing here depends on which.

## D3. Alternatives for the FS base

With the same thread pointer, not 0, in both cells:

| | Xeon 6973P-C | EPYC 9V45 | EPYC 9V74 | EPYC 7763 |
|---|---:|---:|---:|---:|
| Before `reset-user-registers` | 204 | 159 | 146 | 180 |
| **A. `WRMSR` always (chosen)** | 267 | 185 | 172 | 241 |
| B. `RDMSR`, and `WRMSR` if it differs | 232 | 195 | 183 | 238 |
| C. A selector ring 3 cannot load | 205 | 160 | 145 | 181 |

- **B** is better on the Xeon and worse on the two newer EPYC.
- **C** keeps in FS a selector whose descriptor is valid only while the
  kernel loads it: if FS still holds it, the base is intact. It costs
  nothing, but a cell would read 0x3b in FS, and one that saves FS and
  loads it back would end.
- **`CR4.FSGSBASE`** makes the write cheap, and opens both bases to ring 3.

What remains with A is the price of a guarantee that did not exist before
`reset-user-registers`. It reaches any two cells with the same thread
pointer: copies of one template, and two runs of one program, which the
kernel lays out alike. `cell.switch_fp_ns` measures such a pair: both of its
`fp_regs` cells, read in a test, have the thread pointer 0x4d23c0. So the
case has a metric of its own, `cell.switch_same_pointer_ns`.

## D4. The whole, on real CPUs

Medians in ns before `reset-user-registers` and with this change (run
51465145225: six runners, the kernels in turns, four VMMs).

| | Xeon 6975P-C | EPYC 9V45 | EPYC 9V74 | EPYC 7763 |
|---|---:|---:|---:|---:|
| `switch_ns` | 232, 230 | 171, 170 | 146, 143 | 177, 172 |
| `switch_domains_ns` | 265, 264 | 178, 178 | 167, 166 | 210, 202 |
| `switch_fp_ns` | 323, 390 | 345, 361 | 351, 377 | 408, 466 |
| `switch_same_pointer_ns` | none, 295 | none, 192 | none, 167 | none, 230 |

**What remains, per class:**

| | Xeon 6975P-C | EPYC 9V45 | EPYC 9V74 | EPYC 7763 |
|---|---:|---:|---:|---:|
| `switch_fp_ns`, now less before | 68 | 16 | 27 | 58 |
| `switch_same_pointer_ns` less `switch_ns`, now | 65 | 22 | 24 | 58 |

Both metrics get a timing baseline with those of the runner classes, so that
this cost cannot grow unseen.
