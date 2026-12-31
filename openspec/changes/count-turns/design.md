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
