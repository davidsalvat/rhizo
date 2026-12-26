# Proposal

## Why

A domain numbers its cells with a `u32`, which `getpid` returns (issue #568).
Past 2^31 the number is no positive `pid_t`, so a program can take its own
`getpid` for an error; past 2^32 it would start again, and two cells of a domain
could have one number, by which `kill` finds a cell.

A cell can bring its own domain close to there. Each number it causes takes an
identifier of the kernel, and what cells ask for stops at 2^31 of those since
boot (change `refuse-to-reuse-ids`), so it ends just short of the last number.
A child made and ended takes 8.1 us (`cell.child_spawn_us`): about 5 hours. The
copies the host makes there afterwards use up the rest. No cell can do this to a
domain other than its own: a cell moves cells only within one domain, or out to
a new one.

## What Changes

- `i32::MAX` is the last number a domain gives. After it, a child, a copy and a
  move into the domain are refused with nothing changed. Copies and moves of
  several cells take their numbers at once: all or none.
- A resumed cell takes a new number as before, or keeps the one it had if its
  domain has none left. Numbers are never given twice, so no other cell has it.
  Suspended cells of such a domain are not lost.
- A copy whose placement elsewhere is refused goes back under its parent with
  the number it had.
- A cell is told `ENOMEM`. The operator's error names the reason ("the domain
  has given its last cell number"), and each refusal leaves an audit record.

What is left of the consequence: after a cell used up its domain's numbers, that
domain takes no new cells until the VM restarts. New roots, other domains, and
moves out of it work as before.

A cell resumed with the number it had reads the same `getpid`, so a library that
tells a copy only by it does not reseed. Its wipe ranges are wiped and its
generation goes up as in every resume, and nothing else runs from that state: a
snapshot in the kernel is resumed once. One loaded from bytes is a new cell and
never has its source's number.

Who still knows a cell by its old number, and reaches it again when it is kept:

| Holder | With the number kept |
|---|---|
| A signal sent while it was suspended, filed or held | No change: these name the cell by its kernel identifier, and follow it in every resume |
| A program that kept the number (the reply to its `spawn` or `add`, an approval it was shown, `si_pid`) | Its next `kill` reaches the cell, where before it got `ESRCH`. Right: it is the same cell, and each `kill` checks anew that the caller is its ancestor or holds the signal right on it |
| Senders' numbers (`si_pid`) in signals the cell sent | Still name the cell that sent them |
| The cell itself | `kill` and `tgkill` with the number it read before work, where before they got `ESRCH` |
| Handles, `pidfd_send_signal`, observers, input, requests, approvals waiting | No change: by kernel identifier, label or request number, never by this one |
| A parent that waits for its child | No change: there is no `wait` by number; it hears of an end on a channel |
| Numbers inside a saved file | No change: a cell loaded from a file starts a domain of its own, or is a copy with a number of its own |

## Out of scope

A limit on how fast a cell makes children (issue #566).

## Capabilities

### Modified Capabilities

- `linux-abi`: the numbers `getpid` returns are bounded.

## Impact

`rhizo-cap` (the tree, one more error), the refusals in `kernel/src/cell/tree.rs`
and their text in the control kernel. No format or protocol change. No other look
in the domains: the number is taken in the one that counted the cell.
