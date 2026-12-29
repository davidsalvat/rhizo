# Design

## D1. The sign

`smoltcp` answers a wrong acknowledgement to a connection still opening with a
reset, as RFC 9293 asks. That reset, on its way out, is the sign, and nothing
else is: it says that the segment reached the connection (its address and both
ports) and acknowledged nothing we sent. A reset or an ICMP error from outside
starts no try. `Phy` notes the resets sent in answer to frames received, only
in polls that have a connection opening.

Someone who can send such an acknowledgement must know the card port, drawn at
random and shown to nobody but the peer and who sits on the way to it. They
cost the connection two ports; a reset from them ends it, today too.

## D2. The try

- The same `smoltcp` socket connects again from a port drawn as any other: its
  buffers, options and place in the cell's quota stay, and nothing is
  allocated.
- **The deadline stays** that of the first try, and the third port is kept
  until then: the reset we sent may have ended the peer's old connection, so
  the first segment sent again after 1 s can still open it.
- **The port left** goes among those kept from new connections, for as long
  as any other (`keep-recent-ports`).
- **The egress policy and the host's deny floor** are asked again for each
  try. They reset the connections they come to deny when they change, so this
  finds nothing today; it keeps a try from depending on that.
- **Why three:** each try meets a held port only if the peer has many. With
  1,000 of the 28,232 held, one connection in 22,000 meets three.
