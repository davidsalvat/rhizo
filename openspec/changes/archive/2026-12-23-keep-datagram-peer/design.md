# Design

## D1. A flag and six bytes

Bit 6 of the record's option flags says that a peer follows the options:
4 bytes of address and 2 of port. Version 20 refused that bit, so none of
its records has it, and one without a peer is written as before. The
upgrade from version 20 changes only the version number, and cells with no
connected datagram socket pay nothing.

In memory the peer is part of the saved state (`Saved::Peer`), so a record
is no larger than it was and no other state can carry one.

The bit is refused on a socket that is not an open datagram socket, and
with the address 0.0.0.0, which `connect` never keeps.

## D2. The peer is not a right

A file may be forged. The peer is only what `connect` leaves: the default
destination and the filter of what arrives. Every datagram out is checked
against the egress policy when it is sent, so a peer from a file, or from
before the policy was narrowed, reaches nothing the cell could not name
itself.

## D3. Refused sockets

A socket state of its own, 3, for a refusal the program was not told: only
an Inet stream may have it, and never parked, as there is no connection to
come back to. Once told, the socket is as one never connected, so it is
saved as open and needs no new state. Both keep the address the program
bound, not the one a connection gave.

## D4. A datagram socket is never reset

Binding again can fail: the address was the card's and the card has
another now, or the port is taken. The socket was then left reset, a state
the format refuses for a datagram socket, so the next snapshot of its cell
could not be read at all. It now comes back open without an address, with
its peer, and takes a free port when it sends.

The program is told nothing. An error reported once would need a state of
its own in the record, and a datagram socket never reported this one on
`send` or `recv`; `poll` showed a hang-up for ever instead. A server that
must notice reads its address with `getsockname`.

Files up to version 20 may hold such a socket: the step to version 21
makes it an open one, if it has no address and no peer. A version-21 file
that holds one is refused.
