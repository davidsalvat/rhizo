# Design: gate-unknown-classes

## D1. Against the slowest known class, not the default

An unknown class may be the slowest one yet, so its own figures are
compared with the worst any known class holds: the default
(`environments.<env>`) and each of `classes.<env>`. A metric no class
holds keeps the default. Ungated and reported-only names are skipped,
as everywhere.

## D2. Over the VMMs together, by name

As the learned gates of `bench-class-gates`: the geometric mean over
the VMMs of a name, so one noisy VMM cannot fail a run, while a fault
in an operation shows on every VMM at once.

## D3. Three times

The data of the last 62 runs on main with results (2026-12-20 to
2026-12-23), each against the baseline of its commit:

| Runs | Highest ratio | Lowest ratio |
|---|---|---|
| 48 before the regression (all classes) | 1.63 | — |
| 12 with it, unknown classes | 12.92 | 6.31 |

3 is about twice the highest normal ratio and half the lowest regressed
one. It catches a slowdown of a whole operation several times over, not
a 10 % one: that stays the job of the known classes' learned gates.

## D4. Reporting

A failure reads like a learned gate's: the name, the unknown class's
model, the factor and the ratio. `bench.yml` needs no change: its
pattern takes any `unknown runner class: ...` line, and a failing gate
already opens or comments on the timing-gate issue.
