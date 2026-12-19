# Design

## D0. Where the scans are

Read from the code at `9bd561b` (main after #185):

| Operation | Scan | Over | Who pays it |
|---|---|---|---|
| `Net::grant_gone` (`crates/rhizo-net/src/endpoints.rs`) | every socket slot, for the endpoint sockets of the grant | every socket of the kernel | each grant revoked (`Host::revoke`, a refused grant undone, a handle passed in a message that failed), and each grant on a cell that ends (`Grants::cell_gone`, the handles others hold on it): about 9,000 instructions per call with the server load's sockets |
| `Grants::admits` (`crates/rhizo-cap/src/grants.rs`) | every grant, for control flowing up | every grant | a re-parenting, a promotion, a placement and a narrower policy (`Host::handles_admit`, `kernel/src/cell/handles.rs`) while any cell holds a handle |

What a cell's end does not pay, contrary to what design D4 of
`index-grants-per-cell` expected: the grants a cell held on channel ends
whose sockets it held in its files. Its files are released first
(`sched::end`, `release_sockets`), so each socket closes and hands its
grant back, and the host drops those grants before it looks at what the
cell held (`Host::with_handles` runs `drop_handed_back` first):
`grant_gone` is not called for them. Measured: a full extra scan put in
`grant_gone` leaves the end of a cell holding only a channel end
unchanged to the instruction (D4). What a cell's end pays is the handles
others hold on it, revoked with it.

## D1. Endpoint sockets by grant

| Option | `grant_gone` | Making and closing an endpoint socket | Callers and tests |
|---|---|---|---|
| Scan (before) | every socket | nothing more | — |
| The grant's endpoint passed by the caller, its sockets' list walked (`ends`) | the sockets on that endpoint | nothing more | a new signature: every caller (kernel, `rhizo-abi`) and the existing tests change |
| A dense table from grant number to socket, sockets of one grant linked | `O(1)` plus its sockets | a link more in each socket | grows with the largest grant number a test or caller names (`u32::MAX` is a valid number for `Net`) |
| **Sorted `(grant, socket)` pairs, the helpers of `index-grants-per-cell` (chosen)** | `O(log n)` plus its sockets | one entry put and taken, room reserved with the socket | none |

`Net` keeps `by_grant: Vec<(u32, Handle)>`, sorted, one entry per socket
in `State::Endpoint`: put by `Net::endpoint` (the only place a socket
enters that state), with room reserved before the socket is made (the
call already fails with `TooMany` without memory), taken when the socket
closes (`Net::close`) or reads as closed (`grant_gone`). Sockets enter
the state nowhere else (a copy's endpoint, an imported record and a
reset are other states), and `fork`, `export` and `import` keep a parked
endpoint socket as it is.

`grant_gone` takes its grant's entries one at a time, the smallest
socket first: closing an endpoint may release sockets in flight in its
queue (`drain_orphans`), which leave the index as they close, so the
next entry is read from the index after each. The order is the scan's
(by socket number), and a socket closed meanwhile is skipped as the scan
skipped it. It only removes entries, so it still never allocates; nor
does a close.

`rhizo_cap::{under, put, take}` become public so `rhizo-net` uses the
same helpers. `put` and `take` gain a fast path for the largest entry
(a push, a pop): new grants and sockets mostly take the largest numbers,
so most puts and takes skip the binary search and the move. This pays
for the index on the paths that make and close endpoint sockets
(`cell.handle_pass_insns` ends below main, D4) and shaves the grant
indices of `index-grants-per-cell` too.

`Net::check` compares the index with a scan of every socket. In test
builds of `rhizo-net` it runs after every endpoint socket made, every
endpoint socket closed and every `grant_gone`, so every existing
endpoint test checks it at every step; the property test
`sockets_by_grant_match_a_scan` makes, releases, carries in messages and
copies endpoint sockets and revokes grants at random, checking it and
that no socket holds an endpoint through a grant that went. Nothing is
recorded: the snapshot format is unchanged.

## D2. The move's check reads the moved cells' grants

`Grants::admits(tree, cells)` refuses a tree where a cell holds control
on itself or an ancestor. Every caller passes the cells whose ancestors
changed: the subtree that moved (`Host::reparent`), the subtree of each
promoted root (`Host::settle`), the placed cell, which has no children
(`Host::place`), and the subtree whose policy narrowed
(`Host::set_policy`, which changes no ancestor). A grant held by any
other cell has the ancestors it had, and the table held before the
change (every grant and every change is checked), so only the grants
those cells hold can newly have control flowing up. `admits` reads them
through the holder index: `O(k log n)` for the `k` grants the moved
cells hold, instead of every grant. The exposure check after it already
started from `cells`.

The property test `admits_matches_a_full_scan` runs the grant tests'
operations and after each moves a cell (mostly the holder of a control
handle, under the cell it controls) and checks that `admits`, given the
subtree that moved, refuses every move after which a scan of the whole
table finds control flowing up. With the check reading no grant at all,
it fails.

## D3. The benchmarks

Two figures join `rhizo-crowd`, measured after its four, among the same
4,000 grants and its 800 endpoint sockets, and printed on the same line
before the language runtimes (so the AArch64 job counts them):

- `cell.crowded_end_us`: an `idle` cell holding one end of a channel to
  another `idle` cell, which holds a handle on it, is killed, 21 times:
  the handle is revoked with it (`grant_gone`).
- `cell.crowded_move_us`: an `idle` child holding a handle on a cell
  outside the crowd is moved between two parents of its domain, 42
  times: the move's handle check (`admits`).

Their `-icount` twins are `cell.crowded_end_insns` and
`cell.crowded_move_insns`. `bench/baseline.json` is not changed here
(another pull request holds it): they have no baseline yet.

## D4. Results

Instruction counts (`cargo xtask bench --icount-only`, exact), main
with this change's benchmark applied against this change:

| Metric | AArch64 `qemu-virt-icount` | x86_64 `qemu-microvm-icount` |
|---|---|---|
| `cell.crowded_end_insns` | 34,554 → 20,351 (−41 %) | 31,807 → 19,261 (−39 %) |
| `cell.crowded_move_insns` | 58,393 → 32,013 (−45 %) | 62,595 → 32,249 (−48 %) |
| `cell.revoke_insns` (100 derived grants) | 986,705 → 39,825 (−96 %) | 170,806 → 38,618 (−77 %) |
| `cell.crowded_kill_insns` | 13,669 → 13,477 | 12,166 → 11,941 |
| `cell.crowded_resume_insns` | 15,099 → 14,823 | 15,403 → 15,144 |
| `cell.crowded_fork_insns` | 34,531 → 34,428 | 33,398 → 33,282 |
| `cell.handle_pass_insns` | 16,620 → 16,585 | 18,559 → 18,471 |

`cell.revoke_insns` calls `grant_gone` once per revoked grant, 101
times: on AArch64 each walked the socket slots every earlier benchmark
left behind. Without the fast paths of D1, `cell.handle_pass_insns` rose
by 141 and 157 instructions (+0.85 %), the index's put and take; with
them it ends below main. Every other `-icount` figure is within 0.1 % of
main: `cell.grant_insns` +23 on AArch64 (49,337 → 49,360), and on x86_64
`breakdown.fork_touch.frames_insns` +28 (34,677 → 34,705); the rest
within 20 instructions.

The server load at 4,000 cells under `--accel icount` (one nanosecond of
guest time per instruction), x86_64 `qemu-microvm` (AArch64 `qemu-virt`
under `-icount` did not finish the load in 30 minutes, on main as with
this change), two runs each, with `RUN_TIMEOUT` raised for the run only:

| Kernel | `sched_p99` | `wake_p99` | `sched_p999` | `ops` | `per_cell_bytes` |
|---|---|---|---|---|---|
| main with this change's benchmark | 51 and 47 µs | 98 and 90 µs | 1.5 and 1.8 ms | 60,000 and 60,000 | 29,609 and 29,606 |
| this change | 51 and 45 µs | 102 and 78 µs | 1.6 and 1.4 ms | 60,000 and 60,000 | 29,621 and 29,612 |

No change beyond the spread between runs: the workers' ends do not call
`grant_gone` (D0). Each worker exits with its channel end in its files;
the socket closes with them and hands its grant back, and the host drops
it before it looks at what the worker held. What stays above `e402e34`
at the end of the load (design D3 of `fix-density-p99`) is not this
scan, and is left for another change. `per_cell_bytes` grows by about
10 bytes, the index's 8 bytes per endpoint socket (two per pair) and its
spare capacity.
