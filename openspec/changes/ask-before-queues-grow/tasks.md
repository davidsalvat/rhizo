# Tasks

- [x] 1.1 Queues that no limit counts ask before they grow. Verify on the host: asked only to grow, a refusal changes nothing, channels of a limited cell and of the host do not ask, those of a creator that ended do; a refused message with a handle gives `ENOMEM`, and the sender keeps the handle.
- [x] 1.2 The kernel answers from the memory left for cells. Verify in the kernel, on one CPU and on several, with creators that live and that ended: cells without a limit fill their channels, free memory never goes under what is kept and set aside, a new cell runs and a limited cell gets all of its limit. Fails before.
- [x] 1.3 A copy or a loaded cell never has a channel with a message missing. Verify in the kernel: the memory of the second of three messages is refused, on a fork and on a load; the new cell has no channel, and one made with the memory reads all three.
- [ ] 1.4 Counts on both architectures. Verify: `cell.channel_rtt_insns`, `cell.handle_pass_insns` and `cell.loopback_rtt_insns` within their gates.
