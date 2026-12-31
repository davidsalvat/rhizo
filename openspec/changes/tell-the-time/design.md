# Design

## D1. The host's time, once, at the start

`time=MS` is the milliseconds since the Unix epoch when the host starts the VMM. When the kernel is ready to run cells, it takes this as the time of now, and from then on adds its monotonic clock.

- The clock is late by what the VMM and the kernel take to start: tenths of a second.
- The kernel reads no hardware clock. QEMU's `microvm` is started without one, and Firecracker has none.
- Only a control kernel gets the option, the one `rhizo up` starts. An in-kernel test or a benchmark sees the same time in every run.
- A value that is no number, or too large to count in nanoseconds with centuries to spare, is as if absent.

## D2. What it tells a cell

The time of the host, to about a second, and since when the VM runs was known already from the monotonic clock. Both are the same for all cells, so neither tells one of another.

## D3. Left open: a clock that is set again

The time is not asked again. The clock is late from then on in these cases:

- The host sleeps, or the VM is stopped, and the guest's counter stops with it: late by that long.
- The host's clock is corrected or changed while the VM runs.
- The guest's counter runs at a slightly other rate than the host's: up to 0.05%, or 43 s a day.

`rhizo down` and `rhizo up` set it right. To do it while cells run needs a request of the control protocol, and an answer for programs whose deadlines are in realtime, which jump. That is for a change of its own.
