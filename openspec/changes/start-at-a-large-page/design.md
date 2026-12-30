# Design: hand out frames from a large page on

## D1. The search starts at the next block

The allocator looks for a free frame from a hint on, and starts again from the
bottom once it finds none. At boot the hint was the lowest free frame. Now
`start_after` puts it at the first 2 MiB block that starts at or after the
kernel's end. The frames before that block stay free and counted, and the
search reaches them when it starts again from the bottom.

Reserving those frames instead would cost up to 2 MiB in every VM.

Freeing a frame still moves the hint down to it. So the order holds until a
frame before the block has been handed out, which takes a VM whose memory was
full once. After that, those frames are handed out first again when they are
freed.

Where the search for a free 2 MiB page starts does not change: it looked at
whole blocks already.

## D2. What was measured

On `intel-xeon-6975p-c`, 18 to 19 rounds in turns on one machine, with QEMU's
`microvm` and `q35`:

| `laptop.open_us` | `microvm` | `q35` |
|---|---|---|
| Kernel's end moved by 784 KiB | +11.4 % | +10.9 % |
| Kernel's end moved by 2 MiB | +0.9 % | +1.0 % |
| This change, on main | -11.0 % | -9.7 % |
| This change, after 400 cells came and went | -9.3 % | -8.4 % |
| This change, against the kernel size that did best | +3.4 % | +2.8 % |

With this change, two kernels whose sizes differ by 788 KiB take the same time.

On `amd-epyc-7763` the kernel's end made no difference.

## D3. What is not known

What in the processor makes the difference is not known. A 2 MiB boundary was
not chosen as the fastest place, only as one that does not depend on the
kernel's size. AArch64 runs the same code and was not measured.
