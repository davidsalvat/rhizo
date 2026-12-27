# Design

## D1. One time for a domain, a distance for each CPU

A domain's virtual time counts all it is charged, on every CPU: that is what
keeps its cells together within its weight's part, and it stays. What changes
is what it is compared with. Each lane (the domain's queued cells on one CPU)
keeps `ahead`: what to add to the domain's time to have it on that CPU's
clock. A charge still changes one number and counts on all CPUs.

`ahead` is set when the domain comes to a CPU where it had nothing queued:

- as one of its cells wakes there, or is new;
- as one of its cells, after its slice, joins the queue of another CPU than
  the one it was taken from.

The domain is then as far ahead of this CPU's clock as it is of the clock of
its *home*, the CPU whose queue a cell of it was last taken from. A CPU that
takes a cell from another's queue goes by that queue's clock.

**Rejected: one clock for all CPUs.** It would go on at the machine's mean
pace. A CPU with more weight than the mean would then owe all its domains,
and one with less would have them all ahead: neither chooses well.

**Rejected: a virtual time for each lane.** A domain would get its weight's
part on every CPU it has a cell on, so more cells would buy more time.

## D2. No credit, and what a debt is

- **Credit.** A domain behind its home's clock starts at the clock: the
  largest credit it can bring to a CPU is 0. Sleeping, changing CPU and
  having more cells buy nothing.
- **Debt.** What it is ahead of its home's clock is all it used, wherever it
  used it, and has not waited for yet. It is not forgiven for sleeping: the
  home's clock goes on as that CPU works, and the debt is gone when the clock
  has caught up, as it would be had the domain waited in the queue. An idle
  CPU's clock stands still, and so does the debt.
- **Its bound.** A domain runs only while it is not ahead, so on each CPU it
  gets ahead by one slice at most. The distance it takes along is bounded by
  one longest slice for each CPU and two more, over its weight. The first
  wait after any sleep is therefore at most that many slices times the weight
  in the CPU's queue over its own, and one turn.
- **A sleep of days.** Virtual times are 64 bits and wrap: a clock is half
  round after 39 hours of work times the weight on that CPU (162 days for one
  domain of weight 100). A domain that slept that long can seem ahead of a
  clock that passed it. The same bound holds its wait then.

## D3. What is bounded, and what is not

A cell alone in its domain that can run waits at most `2 W / w + 3` longest
slices, `W` being the weights of all domains and `w` its own: the wait depends
on the weights, not on how long the machine has run. The property test holds
every wait to it, over random weights, lengths of slices, sleeps and numbers of
cells and CPUs. It also holds each domain to what the fastest clock went on
(no domain gains) and, if it always has work, to what the slowest did, each
within one longest slice a CPU and two more.

**Not bounded: cells of one domain among themselves.** Their own virtual times
are still compared across CPUs. No growing delay was seen: in the simulation, a
cell that sleeps 1 ms beside busy siblings waits 15 to 20 ms in the median. Its
longest wait was 141 ms, with 7 siblings on 4 CPUs, against 30 ms round robin.

## D4. Cost

- **A switch, by weight:** one more read and one more addition for each domain
  with work on the CPU, and one more store. Round robin: nothing.
- **Coming to a CPU:** a handful of additions, out of line, without a search.
- **Memory:** 8 bytes for each domain and CPU, 4 for each domain, within the
  tables made ready before the tree changes; nothing is allocated in a switch.
  With 65,536 domains on 4 CPUs that is 2 MiB, only while cells share by
  weight.
