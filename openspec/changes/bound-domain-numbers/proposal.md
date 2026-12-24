# Proposal

## Why

A domain numbers its cells with a `u32`, which `getpid` returns (issue #568).
Past 2^31 the number is no positive `pid_t`, so a program can take its own
`getpid` for an error; past 2^32 it would start again, and two cells of a domain
could have one number.

The kernel finds no cell by this number, so nothing reaches another cell because
of it. A cell cannot get a domain there: what cells ask for stops at 2^31
identifiers. The host can, with cells made, copied or resumed in one domain.

## What Changes

- `i32::MAX` is the last number a domain gives. After it, a child, a copy, a
  resume and a move into the domain are refused as when memory runs out
  (`NoMemory`, `ENOMEM` to a cell), with nothing changed.
- Copies and moves of several cells take their numbers at once: all or none.
- A resume undone by the kernel puts the cell back with the number it had, not a
  new one: with none left, the suspended cell would have been lost.

A cell that is suspended when its domain has no number left can no longer be
resumed there. A resume is a copy and needs a number of its own, as libraries
tell a copy by `getpid`. The host can first move it to
another domain: a cell with a parent to one of its own, which starts from 1, a
root under a cell of another domain.

## Capabilities

### Modified Capabilities

- `linux-abi`: the numbers `getpid` returns are bounded.

## Impact

`crates/rhizo-cap/src/tree.rs`, and one line of `kernel/src/cell/tree.rs`. No
format or protocol change. No other look in the domains: the number is taken in
the one that counted the cell.
