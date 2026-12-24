# wait-for-the-card-address

## Why

A turn sent while the network card has no address fails at once with
`EIO` (issue #536). The kernel takes "no address" for a lost broker. It
happens when the address comes late, and when the card's DHCP lease ends
and the link to the broker needs a new connection.

## What changes

- While the card waits for an address and no request left yet on the
  connection, the link keeps the turns and opens the connection once there
  is one. No request was sent, so none can be answered twice.
- They wait 120 s at most, as a whole call may take (design D5 of
  `broker-provider-calls`), counted from the first turn that waits. Then
  they fail with `EIO`, and the next turn starts a new wait. A session
  with no turn to answer does not start one.
- A cell whose turn waits for an address is suspended at once, with the
  turn: the broker has nothing of its session to save.
- The card is polled every millisecond meanwhile, and not every 100 µs as
  when the broker owes a reply.

A lease that ends while a turn is at the broker still fails that turn: its
connection is reset, and the turn may have been computed. A kernel without
a network card, or without an address to ask for, still fails at once.
A broker that refuses the connection does too.

## Impact

- Specs: `accelerators`.
- Code: `kernel/src/cell/accel.rs`, and two small methods in
  `crates/rhizo-net/src/wire.rs`. No format or protocol changes.
