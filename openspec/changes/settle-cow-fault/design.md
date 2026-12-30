# Design

## D1. What the first taking pays

Ten forks of one template, each writing its 256 pages; time per fault of each
fork in ns, medians over the boots of all four VMMs (`microvm`, `q35`,
Firecracker, Cloud Hypervisor), run 52670587189:

| | Forks 1, 2, 3 | Fork 10 |
|---|---|---|
| **EPYC 7763** (676 boots): first in the boot | 443, 300, 255 | 224 |
| again | 220, 220, 220 | 217 |
| again, all free memory written before | 425, 227, 224 | 220 |
| **Xeon 6975P-C** (600 boots): first in the boot | 816, 491, 420 | 386 |
| again | 394, 372, 365 | 359 |
| again, all free memory written before | 689, 434, 403 | 369 |
| the same, the next 1,200 frames written once more | 405, 372, 365 | 359 |

- Writing all free memory puts other lines in the caches. The cost of the first
  taking is then back, so it is the caches, not the start of the boot.
- Writing the frames that come next puts those in the caches, and 59 to 97 % of
  the first fork's extra cost is gone on the six machines, less on the later
  forks. So it is the copied pages, not the kernel's code or tables.
- It is not the host giving the VM its memory: with every free page written
  before the first taking, that taking still costs 2 to 86 % more than the next
  one (3 to 31 % without; run 52667159621, eight machines). On Firecracker alone the first fork pays the host too, some
  10 us a page. The median of five forks leaves that fork out.

## D2. The first taking is printed, not gated

Its cost is the machine's memory. A loss in the kernel's own work shows in the
second taking. Between the medians of three boots each, that one spreads less
on each of the six machines and four VMMs.
