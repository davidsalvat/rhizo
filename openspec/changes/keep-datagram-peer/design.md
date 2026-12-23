# Design

## D1. A flag and six bytes

Bit 6 of the record's option flags says that a peer follows the options:
4 bytes of address and 2 of port. Version 20 refused that bit, so none of
its records has it, and one without a peer is written as before. The
upgrade from version 20 changes only the version number, and cells with no
connected datagram socket pay nothing.

The bit is refused on a socket that is not an open datagram socket, and
with the address 0.0.0.0, which `connect` never keeps.

## D2. The peer is not a right

A file may be forged. The peer is only what `connect` leaves: the default
destination and the filter of what arrives. Every datagram out is checked
against the egress policy when it is sent, so a peer from a file, or from
before the policy was narrowed, reaches nothing the cell could not name
itself.
