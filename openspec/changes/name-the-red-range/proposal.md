# Name the merges between which a red timing began

## Why

The timing-gate issue lists the commits since the last green run of any
runner class. That says little about a figure of one class, and nothing about
which metric began when: for run 52320374758 it named one commit, while
`cell.suspend_p90_us` had been over its limit on that class since d66ce30.
Runs that were cancelled in between are not mentioned.

## What Changes

- For each red metric the issue names the last finished run of the same class
  that had it within its limit, how many runs in a row have it over, the first
  of them, and the merges between the two.
- It shows what the class read, some runs before the range included, and what
  other classes read in between.
- It says when there is no earlier run of the class, and how many runs were
  cancelled or have no results left.

No run is added, and no bisect is started: that stays a step by hand.

## Impact

- Specs: `benchmarks`.
- Code: `.github/scripts/red-range.py`, `.github/workflows/{bench,ci}.yml`.
