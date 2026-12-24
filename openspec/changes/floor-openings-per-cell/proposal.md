# Open the floor for one cell

## Why

`rhizo run --egress model --llm URL` carves the endpoint out of the deny floor.
The floor is one list for the VM, so the endpoint is open to every cell whose
policy allows it, `full` included, and stays open when the cell has ended.
Since `wider-deny-floor` holds private ranges, this is how a model on a private
address is reached, so it is used more.

A matching policy rule cannot open the floor by itself: `--egress
tcp:192.168.1.5:5432` would then do what only `rhizo up --allow` may.

## What Changes

- A policy rule may carry a mark: it opens the floor, for the cells that hold
  that policy and no other. Only a request of the host sets it, on one address,
  one port and TCP.
- `--egress model --llm URL` sends its rule marked, and no longer changes the
  VM's floor.
- The help and docs of `rhizo up --model` say that every cell whose policy
  allows the endpoint reaches it, and name `run --llm` as the narrow way.
- Copies keep the mark with the policy. A child's rule has it when it is within
  a marked rule of its parent. No file brings it.
- Control protocol version 13 (reserved; it follows version 12 of
  `show-whole-approvals`).

## Out of scope

- What the operator opens for the whole VM at `rhizo up`: `--model`, `--allow`,
  `--allow-host-port`. They name no cell.
- `--index`, which is for builder cells only already.

## Impact

- Specs: `networking`, `control-plane`.
- Code: `rhizo-cap` (`Rule`, `intersect`, placing and changing policies),
  `rhizo-net` (`allows`), `rhizo-control` (a bit of a rule), the control kernel,
  `cli` (`floor::carve` goes for kernels of version 13).
- The snapshot format does not change.
