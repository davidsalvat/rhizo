# Proposal

## Why

What cells ask for (children, modules, moves to a root) stops once 2^31 kernel
identifiers were given since boot, and all the cells of a VM share that half
(issue #566). One cell that makes and ends children alone uses it up in about 5
hours, at the 8.1 us of `cell.child_spawn_us` (calculated, not run). From then on
no cell of any domain gets a child or a module until the VM restarts. Cells that
run and what the host does are not affected.

The same loop hurts nearer by. Each child also takes a number of its domain, and
those end at 2^31 - 1 (change `bound-domain-numbers`). So a child with the right to
spawn can use up nearly all numbers of the domain it shares with its parent and siblings,
and the last ones go with the host's own copies there.

## What Changes

- A domain may ask for at most 1/16 of the identifiers left. One hostile root can
  take 6 % of the cells' half, in 17 minutes, and is then refused with `EDQUOT`.
  The others go on.
- Domains that come out of one another, by promotion or a move, share one count,
  so a cell gets no more by promoting its children.
- With that, cells can use up at most 6 % of the numbers of their own domain, so
  the host can still copy and move cells there.
- Each refusal leaves an audit record, folded as other denials. One more record
  comes when three quarters of the half are used, naming the live root whose
  domains asked for most.

## What it does not solve

- Only the host makes roots with a count of their own. If it starts one hostile
  root after another, 81 of them leave 0.7 % of the half. An honest domain that
  asked for a million identifiers is refused there. How many roots a tenant gets is
  for the host's admission. Only 64-bit identifiers end this; they stay open
  (design D5).
- A child can still use up the count it shares with its parent and siblings. They
  then get no children either, but the host still makes cells there.

## Capabilities

### Modified Capabilities

- `cells`: what a domain asks for is bounded by what is left.

## Impact

`rhizo-cap` (the count of a family of domains), the three places in
`kernel/src/cell` that check the half today, and the texts of the refusal. The
check replaces the one of today. No format or protocol change.
