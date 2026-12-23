# Design

## D1. What the file holds

The snapshot taken at `ready`. Its memory is the interpreter's and the
builder script's. It holds the build's token, which is dead: it opens nothing
once the build ended. `module build` saves it after `Proxy::end`, not
before, so no file with a live token is ever written.

## D2. What starts the warm-up

Nothing new. The script waits for the end of its build in a loop that ends on
`EACCES`. A loaded cell is no builder and gets no egress, so its next
connection is refused with that and it goes on to import. A module that asks
for egress gets it at `add`, as now, never for its warm-up.

## D3. What can go wrong at load

Today a load runs no code. With this change it runs a reviewed package's
import on the loading host, in a root cell with no network, no handle and no
channel. So:

- it has a deadline (60 s) and the memory limit of the module's `min_limits`,
  or the host's default;
- a cell that ends, runs out of time or changes a file is killed, and nothing
  is entered in the table;
- its output is shown with control characters escaped, a bounded amount;
- its audit record names the module whose warm-up it was.

Loads of one VM go one at a time, as they do now.

## D4. What is still taken on trust

The memory at `ready`. No package code has run in it when `module build` made
the file. But a file made by hand can hold any memory there, and
`module review` cannot tell. The signature covers it, so the signer vouches
for having built it, or for who did.

To need no such trust, a module would ship files and no memory: the loading
host would start its own interpreter on them. That needs a way to start a cell
with a tree of tens of MiB of files (a `run` carries small files only), which
is a protocol and a kernel change. It is the better end, and the step here is
on the way: the warm-up at load, its checks and its deadline are the same.

## D5. Lost alternatives

- *Compare the memory of two builds.* It differs by design: seeds, addresses,
  times.
- *Fix every source of difference so that it can be compared.* Hash seeds,
  clocks, random devices and addresses, in every package: never finished.
- *Warm up at each `add`.* The same assurance, at the cost of the fast fork
  modules exist for.
