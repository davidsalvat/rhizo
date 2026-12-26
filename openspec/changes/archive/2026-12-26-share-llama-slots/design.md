# Design: a local server's slots between domains

## D1. Which slot a request gets

The first of these that there is:

1. The domain's own slot that keeps at least half of what it holds, the one
   that shares most with the request. As before.
2. A slot that nobody holds: never used, left by a failed request, or of a
   domain without sessions.
3. If the domain holds its share or more, its own.
4. If it holds less, one of a domain that holds more than its share.
5. Any.

Among several it is the one unused for longest. The **share** is the slots
divided by the domains that hold one or ask for one, rounded down, at least
one.

- **It bounds nothing by itself.** With eight slots, a domain alone holds
  eight. When a second one asks, it takes one, and the first goes on with
  seven. The second takes more as it needs them, up to four.
- **An idle domain keeps what it holds**, up to its share, while it has a
  session. Its next turn is then as cheap as its last.
- Case 5 is for more domains than slots: each turn may then compute its
  whole context, as before. The answer is a server with more slots.
- The slots that a division leaves over stay with who took them.

## D2. What was not chosen

- **A fixed bound for each domain** leaves slots unused when a domain is
  alone, which is the common case.
- **Shares by weight.** Nothing asks for them yet.
