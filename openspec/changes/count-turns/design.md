# Design: count-turns

## D1. What a poll did, and for whom
The boot CPU polls the network card and then the link to the broker, which knows
the cell of each session: no session is looked for.

- **Its own work.** Taking a turn, framing it, reading a reply and answering
  with it are timed one by one, each to its cell. A reply that copies of a
  session share is split evenly.
- **The card's poll** moves every cell's frames. `smoltcp`'s side of the card
  counts those that go to or come from the broker's address and port, and all.
  The broker's part of the time is split by bytes among the replies read and the
  turns sent in the poll before, whose frames leave in this one; frames that
  only acknowledge are of the turns carried last. No cell can be the peer of a
  broker's frame: the broker is in the deny floor.
- **What a poll takes by itself** is nobody's: the last poll that moved no frame
  gives it.
- **Never more than it took.** All the parts of a poll together are at most the
  poll. The part of a cell that ended meanwhile is charged to nobody.
- The charge is as a request's (`count-answers`, D1): no slice, to the domain,
  its caps and the cell's CPU-time limit. A poll inside other work for a cell is
  left out of that work's charge.

So a cell pays for its own turns and a part of the polls that carry them.

## D2. What nobody pays
- A poll without a frame of the broker's, while a reply is owed.
- Looking at which sessions have new turns, and moving bytes between the link and
  its socket.
- The greeting of a new connection.

## D3. Cost
With no session open, one more test in each poll of the card. With one, one look
at each frame, and some readings of the clock and one charge for each turn sent
and each reply.

**What a turn pays: `accel.token_rtt_us` on real machines.** The commit before
and this one, boot by boot in turns: 712 pairs of boots on 6 machines and 4 VMMs
(run 52940303579). A first run of 60 pairs had been too short to tell: +3.8 %,
95 % range -0.4 to +7.9 (run 52921047485).

1. The measure set before the run, the mean of the pairs' percentages: +6.53 %
   (+1.32 to +13.90). The bar, a mean within 2 %, is **not met**.
2. That measure says little here. The same pairs turned round, before over
   after, give the old commit 8.9 % slower. Four boots with turns of 1.2 to
   2.0 ms, two on each side, cause most of it. No pair is left out.
3. Measures chosen after seeing the data: the mean logarithm of the ratio,
   +0.52 % (-1.73 to +2.55), and the median of the pairs, +0.73 % (+0.57 to
   +0.89). The independent one is a probe that takes turns in one boot (24
   boots, 14,400 turns each way in each, run 52939275651): working the charge
   out costs 0.69 us a turn (+0.38 to +1.02), +0.64 %, and applying it nothing
   that shows (+0.09 us, -0.08 to +0.26).
4. The eight groups, by the logarithm:

   | Group | Pairs | Change (95 % range) |
   |---|---|---|
   | Firecracker | 178 | +0.9 % (-0.7 to +2.6) |
   | Cloud Hypervisor | 178 | -2.9 % (-11.3 to +5.0) |
   | QEMU `microvm` | 178 | +1.5 % (-0.6 to +3.5) |
   | QEMU `q35` | 178 | +2.6 % (+0.9 to +4.5), cause not known |
   | AMD EPYC 7763 | 112 | +4.6 % (-0.6 to +11.3) |
   | AMD EPYC 9V45 | 240 | -0.8 % (-2.8 to +1.2) |
   | AMD EPYC 9V74 | 120 | -1.1 % (-12.2 to +8.7) |
   | Intel Xeon 6975P-C | 240 | +0.7 % (-0.1 to +1.6) |

5. Accepted as a price: about 0.7 % a turn, more on `q35`, for a cell to pay for
   its own turns. `bench/baseline.json` does not change.
