# Proposal

## Why

`compare` run 51923940109 (task 7.4 of `add-vm-comparison`) timed a whole
save and a whole load of the comparison's agent through files on the host.
Loading a whole file is the largest loss in that table: 855 ms until the
answer at 128 MiB of state, 2.6 times a Firecracker restore (332 ms). As
the host sees it, 90 to 95% of a whole save or load is the bytes crossing
TCP into or out of the VM:

| 128 MiB of state | Save | Load |
|---|---|---|
| The bytes over TCP | 955 ms | 775 ms (host side) + up to 18 ms |
| Encoding or decoding, CRC32C, audit | 19.5 ms | within 18 ms |
| The file on the host (page cache) | 30.5 ms | 51 ms |
| Rate of the whole operation | about 135 MiB/s | about 160 MiB/s |

An earlier run on another machine class saved at about 80 MiB/s. A virtio
network card, or a memory copy, moves several GiB/s. The kernel is far
from either, and the cause is not yet shown by figures.

There is a second fault. The kernel moves those bytes in a loop inside
the control request, so no cell runs during a transfer: a 128 MiB save
stops every other cell for about a second.

## What changes

This change is written in two steps. This draft is the first.

1. **Find what limits a transfer, with figures**, in release builds on a
   runner with KVM (design D1, D2):
   - bytes per VM exit and per look of the kernel at the card;
   - the frame size and the offloads the card negotiated (today: MAC
     only; no checksum offload, no segmentation offload, no merged
     receive buffers; 1,514-byte frames);
   - the TCP window and socket buffer sizes (64 KiB each on the card's
     sockets) and the round trip the host measures;
   - copies per byte;
   - how long the boot CPU spins, idles or waits.
2. **Choose among the options with those figures** (design D3), then
   write the requirements and the tasks of the chosen one:
   - TCP as it is, with larger windows and the card's offloads;
   - the bytes over vsock, which the control channel already has: no
     host network, no second connection with its own secret;
   - for a load, answering before every byte has arrived, as Firecracker
     faults pages in. This changes what the file's checksum means, so the
     design must say what is verified before a page is used.

Every option must keep these conditions:
- other cells wait at most 5 ms during a transfer;
- the memory of buffers is counted;
- the peer is as untrusted as today;
- a cut transfer leaves nothing behind.

**Metric:** `cell.save_mib_s` and `cell.load_mib_s`, the MiB/s of a whole
save and a whole load in `cargo xtask bench`.

## Impact

- Code (after the choice): `kernel/src/cell/transfer.rs`,
  `kernel/src/control.rs`, and the card (`crates/rhizo-virtio`,
  `crates/rhizo-net/src/wire.rs`) or the vsock device (`vsock.rs`,
  `kernel/src/vsock.rs`). The host's end is `xtask/src/control.rs` and
  `cli/`.
- A move to vsock, or a load that answers early, changes the control
  protocol. Its version is reserved from the coordinator before any code.
- Specs: `control-plane` (save, load, the 5 ms bound) and `benchmarks`
  (the two rates).
