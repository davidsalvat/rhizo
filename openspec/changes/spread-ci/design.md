# Design

## D1. The host tests once, in `quick`

`quick` and part 2 ran the same command, `cargo test --workspace` without the
kernel and the cells: 2,035 tests. None of them looks for QEMU, KVM or the
sources that only part 2 has; the one that depends on the environment needs
`RHIZO_LLAMA`, which only `quick` sets. `quick` runs for every change but docs,
and `ci-ok` needs it.

`cargo xtask ci` alone still runs them: only `--no-host` leaves them out. The
parts are then dealt without that step, so they stay even.

## D2. A machine for each step and VMM

VMs on a tap device run one at a time, so another machine is the only way to run
them at once. `ktest`, `ktest-smp` and `control` took 309, 210 and 183 s on
Firecracker, builds included. The boot check and Node.js (112 s) go with
`control`, the shortest.

**Rejected: a tap device for each VM.** It would run them beside each other on 4
CPUs, and the tests with 4 virtual CPUs need them.

## D3. q35 in the last part

Its test VM has one CPU. Beside `ktest` (1) and `ktest-smp` (counted as 2) it
fills a 4-CPU runner, and all three boot the same kernel. It keeps its check:
the card must be on virtio-pci.

## D4. The test of the deal

It allowed a difference of a quarter of the longest step. With the times of
x86_64 the host tests are 43 % of all, and no deal does better than 805 against
1,005. It now asks for at least two fifths in each part, of all the steps and of
those without the host tests.

## D5. Host tests built with optimization

With D1 to D3 the quick checks are the longest job: 9.0 min, of which 6 run the
host tests one crate after another. They were built without optimization, and
most of the time goes into property tests and fuzzers. At `opt-level = 1` the
tests of `rhizo-abi`, `rhizo-cap`, `rhizo-cell` and `rhizo-snapshot` take 25 s
instead of more than 100 on the same machine.

Dependencies stay unoptimized. With them the tests took 19 s, but a CI run
compiled 93 crates instead of 16, 1.5 to 2.5 min more, and always would: the
key of its cache does not change with a profile, so the new ones are not saved.

Only the `test` profile changes. The kernels and cells that VMs boot are built
with `dev` and `release`, as before.
