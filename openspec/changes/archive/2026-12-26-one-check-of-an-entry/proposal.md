# Proposal

## Why

An entry of `/run/rhizo` outlives its grant, and the grant's number is given
to a later grant. Five places compare the holder and the label by hand so that
a stale entry reaches nothing. All five are right today, but a sixth would
have to remember it. Numbers with a serial were measured instead and rejected:
19 to 20 % more instructions for a revocation.

## What Changes

- One function of `rhizo-cap`'s grant table takes the holder, the label and
  the number, and gives the grant only if all three agree. The five places use
  it. Nothing a cell sees changes.

## Capabilities

### Modified Capabilities

- `cell-hierarchy`: what a stale entry reaches, so far only in the code.

## Impact

`rhizo-cap` (`grants.rs`), `rhizo-abi` (`packets.rs`, `files.rs`),
`kernel/src/cell/asks.rs`. No format or protocol change.
