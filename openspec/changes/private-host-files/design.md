# Design

## D1. A random name, not one made from the target's

The process number in the name would also keep two saves apart, but it can be
guessed, so another user could hold the name in a directory they write to.
The random name comes from the same source as the keys (`keys::random`).

A name without the target's keeps within the longest name a file may have.
A `rhizo` killed half way leaves a `.rhizo-*.partial` file, of mode 0600; the
next save cannot know whether it is still being written, so it leaves it.

## D2. Always 0600

An option to choose the mode has no user yet: `chmod` afterwards does it, and
says so in the open. Module files are private too: a warm module holds what
its warm-up put in memory.

## D3. A link at the target is replaced

As `save` did already, by renaming over it. Only `snapshot upgrade` wrote
through one.
