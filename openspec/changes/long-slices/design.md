# Design: long-slices

## D1. Two ticks are a slice
A cell gives its CPU up at the second tick, 20 ms, or one piece of a call
later. The longest slice the domains count is that at most. It is rounded up
to a sixteenth as before, to 20.97 ms, which leaves room for the piece.

Measured on GitHub's machines: on one CPU, no slice of 10,220 ends later than
that. On 4 busy CPUs about 1 slice in 600 does, as its timer interrupt comes
late. The cause of the late interrupt is not shown.

The domain, its cell and the caps above it are still charged all the time.
Only the order changes, in the function a slice longer than any before already
takes: an ordinary slice does nothing new.

## D2. The bound
A domain runs only once it has no more than its part, so what it is ahead by
is never more than its last slice. Slices of two ticks or less keep the bound
they had, one slice. A longer one adds what it ran past two ticks, until its
domain runs again. So the sum has one term for each domain and does not grow
with time. The domains have caught up once each that ran past two ticks has
run again: the bound is two ticks alone.

The bound before was the longest slice so far, however long. It was less than
this one right after several long slices, and more ever after.

## D3. How long a test runs
A test of shares ran for 100 times the longest slice. It runs for 100 slices as
they are counted, and 20 times the longest: what a domain owes for a long slice
is then at most a tenth of its part.
A run that gets nowhere still fails: `xtask` ends one that prints nothing for
60 s.
