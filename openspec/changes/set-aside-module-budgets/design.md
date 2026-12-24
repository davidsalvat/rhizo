# Design

## D1: a second number in the meter

The meter of a limited cell holds the frames its limit leaves
(`limit - used`) in `RESERVE`. It now holds its module budget's rest too, a
number the cell itself may not take from. Each operation that changes the tree
adds one sum to `RESERVE`, both numbers of every cell it touched included, so
no CPU sees memory that moves from one to the other as free.

The rest of a budget goes down by a module's charge when the module enters the
tree and up when it leaves; a module with a budget of its own holds that one.
A suspended cell's meter keeps the number; a template has no meter, as it
takes nothing more, and what is made of it gets one. Dropping a meter gives
both back.

Rejected: a sum over the tree of all budgets left, kept as budgets change. It
needs its own count in each operation of the tree, beside the meters that
already follow them.

## D2: admission

A new root and a copy ask for their whole limits, as before. A changed limit
asks for what it grows by: the old one is whole already, in use or set aside.
Comparing with the cell's own part would ask for its budget and its children's
limits twice.

## Not in this change

When a cell ends, is suspended or resumed, one meter goes before the next one
holds its frames. Another CPU can take them in between. Tasks 2.1 and 2.3 of
`count-inherited-memory` close that.
