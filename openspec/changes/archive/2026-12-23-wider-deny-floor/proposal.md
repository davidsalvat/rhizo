# Hold private addresses in the deny floor

## Why

The deny floor holds the host as the guest sees it: the card's gateway and
name servers. A cell with egress `full`, or with a rule wider than it needs,
still reaches the host by its other addresses, the operator's network
(routers, databases, printers), VPNs, the other guests of a bridge, and the
cloud metadata service at 169.254.169.254, which gives out credentials.

## What Changes

- The kernel always holds in the floor 10.0.0.0/8, 172.16.0.0/12,
  192.168.0.0/16, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, 0.0.0.0/8,
  240.0.0.0/4, and the card's own address and network, public or not. The
  last two follow the lease.
- `rhizo up` adds the addresses of the host's interfaces.
- `rhizo up --allow PROTO:CIDR:PORTS` opens an endpoint or a range. A range
  opens neither the host's own addresses nor what `--deny` holds; an exact
  address does. The floor's audit record shows it, as it does every change.
- `--model`, `--index`, `--allow-host-port` and `--llm` work as before: each
  opens an exact endpoint.

**Breaking**: a cell that reaches a private address by its egress rules alone
gets `EACCES` until the VM is started with `--allow`.

## Out of scope

- Opening a range on a VM that runs.
- Addresses the host's interfaces get after `rhizo up`: private ones are held
  all the same, public ones are not.
- The public address of a host behind NAT, as most cloud machines are: no
  interface has it, so it is not found. `--deny` holds it.
- Opening the floor for one cell. `--egress model --llm` on a private address
  opens it for every cell whose policy allows it, and for good, as before
  (change `floor-openings-per-cell`).
- What an allowed public address forwards to a private one.

## Impact

- Specs: `networking` and `control-plane`.
- Code: `rhizo-net` (`floored`, `is_host`), `cli/src/floor.rs`. No change of
  the control protocol: the floor's request already carries ranges.
- Name servers stay in the floor. A cell that is to use one needs
  `--allow udp:A.B.C.D:53`, which was not possible before.
