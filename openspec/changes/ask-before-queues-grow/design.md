# Design

## D1. The ask

A queue asks only where it has to grow, for the new buffer whole, as the old
one goes once it is copied. Asking and holding are one step under the frame
allocator's lock (`memory::set_aside`); the heap takes the frames out of what is
held, and the rest goes back once the queue has grown. A send into room already
there does the comparisons it did before.

## D2. Within another hold

Memory held for a copy is one value per CPU. A queue may have to grow while its
CPU holds some: the channels of a copied cell are filled while the memory of
the copy's tables is held.

The rule: **an ask that may run inside another hold is made beside it**
(`memory::set_aside_within`). What was held stays set aside, so the free memory
the ask is compared with leaves it out, and it is the CPU's again after
`release_within`, or at once if the ask is refused. Two levels are all there
are: what runs inside a queue's ask is the heap. Any other ask must run with
nothing held, which a debug assertion checks.

## D3. What a refusal means

A message is refused whole, with `ENOMEM`. An observer misses the output, as it
does when its queue is full. A copy gets no such channel. A model session whose
answer cannot be queued ends, as after any answer it could not take (change
`one-answer-per-turn`): a session of a cell without a memory limit can so end
where the memory is promised to others.
