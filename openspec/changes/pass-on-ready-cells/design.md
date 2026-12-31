# Design: pass-on-ready-cells

## D1. Before each request
The boot CPU looks for a ready cell, and for an idle CPU that can take it,
before each request it answers, and wakes that CPU (`left_by_host`, which host
operations use already). It also leaves the earliest deadline to an idle CPU's
timer. With no idle CPU, or nothing ready, it costs one look under the
scheduler's lock.

Waking at each request, and not only before those that may take long, keeps the
rule simple. On KVM a refused request, the shortest there is, takes about
0.6 % longer, and a child's spawn takes the same within the spread.

## D2. Stop conditions stay as they are
A cell left ready while a run's stop condition works stays for the boot CPU's
next look (`Host::hand_over`). A condition mostly reads one cell and is done:
given away there, cells would change CPU at every pass.
