# Design

## D1. The ranges are in the kernel

Sent by `rhizo up` they would take six of the floor's 64 rules, be missing
from a kernel started otherwise, and cost six rules at every check. In the
kernel they are one comparison of constants.

## D2. A range opens no host by accident

Every carved out rule was an exact endpoint. With ranges, `--allow` of
10.0.0.0/8 would open the gateway of QEMU's user network, 10.0.2.2, and with it
all that listens on the host's 127.0.0.1. So what the floor holds by name (the
gateway, the name servers, the card and its broadcast address, multicast,
`--deny`, and the addresses `rhizo up` found) opens only to a rule with a /32
address; private ranges and the card's network open to any.

## D3. The card's network

A neighbour on the card's network trusts it as it does a private one, and on a
bridge it is another guest or the host. Its first and last address are kept
when the lease is applied, so that a check compares integers, and the check for
the broadcast address no longer walks `smoltcp`'s addresses.

## D4. The host's own addresses

`getifaddrs` lists them once, at `rhizo up`, each a /32 `deny` rule, but those
a `--deny` range holds. A host with more than 64 is refused with a message that
says so, rather than started with some left out.

## D5. Every rule in the audit log

A record holds 200 bytes, six rules or so, and cut the rest. With the host's
addresses in the floor the cut would fall on what was opened, so openings
come first and a floor takes as many records as it needs. Other kinds of
record keep their one.
