# Design: wake-before-freeing

## D1. Wake first, then free
The CPU that ran a cell that ends takes the scheduler's lock to charge its last
slice, and frees its memory after that. Between the two it now files the cells
the ending one woke and wakes an idle CPU for what is runnable, as after any
other slice. What the end itself wakes, such as a peer whose channel closes, is
filed once the end is done, as before.

- Only if another CPU idles: else it is one test, and busy CPUs look at their
  next slice's end.
- With exclusive CPU sets, a CPU of each class that has runnable cells is woken,
  as after a slice.
