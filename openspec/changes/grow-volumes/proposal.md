# Grow a volume

## Why

A volume's size is fixed when it is made (`add-volumes`, D2). Whoever chose
too little has one way out: make a larger volume, copy the files with a cell,
and give the new one to every cell again. The cells must stop for that, and
the store needs room for both. The store has the same limit: its file cannot
be made larger once it exists.

## What Changes

- **`rhizo volume grow NAME [--size SIZE] [--files N]`** raises what a volume
  may hold, while cells use it. No data is copied: it is one write of the
  store's table. A write that failed with `ENOSPC` works when made again.
- **`rhizo volume create ... [--max-size SIZE]`** says how far the volume can
  grow. The room is kept in the store, whose file is sparse: it takes nothing
  on the host until written.
- **`rhizo up --store-size`** larger than an existing store makes it larger.
- `rhizo volume ls` shows the size, what is used and how far it can grow.
- `rhizo` warns when the volumes may take more than the host has free.

### Out of scope

- Making a volume smaller (design D6), or changing its cache.
- Growing past the largest size chosen when it was made (D2).
- Growing by itself when full: a cell must not take disk and memory that the
  host did not give.
- Giving freed blocks back to the host, and limits on requests per second.

## Capabilities

### Modified Capabilities

- `volumes`: the limits, how they grow and what a failure leaves.
- `control-plane`: the commands.

## Impact

`rhizo-fs` (the store: table, layout and the limits of an attached volume),
the kernel's volume requests, the control protocol (one request, in the next
free version) and `rhizo`. No system call changes, nor any path of a cell
without a volume.

It builds on phase 4 of `add-volumes` (#767, #819, #834) and is archived after
it. Task 1.1 should land **before** #834, which lets people make stores (D5).
