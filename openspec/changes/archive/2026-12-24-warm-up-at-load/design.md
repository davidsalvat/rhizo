# Design

## D1. What the file holds

The manifest stays where it is, at the end. Before it, instead of a snapshot:
the lockfile, then one wheel for each pin in the order of the lockfile's
normalized names, each part behind its length. A new manifest key says so,
`contents = "wheels"`. A manifest without the key means a snapshot, as today.

The host reads the wheels from the package proxy's cache. A pin may allow
several files, so it takes the ones the proxy served to that build, which its
summary names. Reading a file checks each wheel's SHA-256 against its pin and
that no pin or byte is left over. The host never unpacks a wheel: that would
put a parser of hostile files in the operator's process.

The manifest loses `builds`, which no reader could check, so that the file
depends on its contents only: two people who build the same lockfile get the
same digest, and can compare.

## D2. Load

1. `run` starts the VM's own `python` with `rhizo_build.py`, as a root cell
   with no egress, handle or channel. It prints its version and waits.
2. The host writes the wheels into the running cell with `write file`, in
   parts of less than 1 MiB (what a request carries), then an empty file that
   says they are all there.
3. The script joins the parts, checks each hash again, unpacks and compiles as
   a builder does, removes the wheels and prints the tree's digest.
4. The host compares it with the manifest's, and only then lets the script
   import the packages `warm_up` names, with a second empty file.
5. At `warm` the host freezes the cell and enters it in the table with
   `load module`, which takes any template.

All of these requests exist, and the prototype used 1 to 3 and `freeze`. It did
not try the second wait, nor `load module` on a cell frozen in place; the kernel's
code takes any template there.

**Between its start and the digest, the script prints nothing a wheel chose,
except in an error that ends it** (decided by the coordinator). The host acts on
the lines it reads, and a wheel chooses its files' names and text: a compiler's
warning about a file with line breaks in its name printed a digest of the wheel's
choice before the script's own, with no code of the wheel run. So the compiler's
warnings are off, a file name that cannot be printed ends the script, and so does
any error, in one escaped line. A builder's install keeps the same rule. On the
host, a cell that ends before `warm` is a failed load, whatever it printed.

**The digest is the cell's word here**, unlike in a build. When it is printed
no package code has run, and the interpreter and script are the loading host's
own. Compiling reads hostile sources, but whoever broke the compiler
would only gain what importing the package gives anyway. Computing it on the
host needs a save: with it, 0.5 to 0.8 s for the small package and 10 to 12 s for
numpy.

## D3. Build

The builder installs as today. At `ready` the host suspends it, saves it,
computes the tree's digest and ends it: **no package is ever imported in a
cell that had a network**. Then the host writes the module in memory and loads it
once, D2's way, without entering it in the table. This one is saved before and
after the import, so a package that changes files is refused by name. Only then
is the file written.

## D4. What can go wrong at load

Today a load runs no code. Now it runs a reviewed package's import on the
loading host, so:

- it has a deadline for the whole load, from the start of its cell, 60 s unless
  `--deadline` says otherwise. `rhizo` enforces it, and gives the cell a deadline
  in the kernel 10 s later, which kills it if `rhizo` is gone. Two short moments
  remain in which a `rhizo` killed with `SIGKILL` leaves a cell: one frozen and
  not yet in the table, and one a build or a review has suspended to save it.
  Neither runs code, `rhizo ps` lists both and `rhizo kill` ends them. The
  script gives up after an hour without the host, which covers a cell started
  and not yet given its deadline;
- its memory is bounded: until the rule of `finite-default-limits` for cells
  without a limit replaces it, `rhizo` gives the cell a limit of three quarters
  of the memory free when it starts, and takes it away once the cell is frozen.
  Wheels larger than that start no cell. The kernel sets the limit aside at
  once, used or not, so while a load runs the other cells have a quarter of what
  was free, besides what they hold. A second load started meanwhile gets three
  quarters of that quarter, and leaves a sixteenth. For that, the free memory
  the control kernel reports is what cells may still take, without what is set
  aside. Counted with it, a second load, or one beside a cell with a large
  limit it does not use, would ask for more than there is and be refused.
  The limit and that rule must not both hold: the rule measures what is left
  after the limit is set aside, so while a load runs, a cell without a limit
  that holds more than three quarters of what was free could take no page, and
  a page fault would end it. What turns the rule on takes the limit away;
- a cell that ends, runs out of time or gives another tree is killed, and
  nothing is entered in the table;
- its output is shown escaped and bounded, as a builder's is;
- its audit record names the module.

A package that behaves differently at each import can still do so at a load.
That is what running it means; what goes away is memory that nobody can trace to
a pinned file.

## D5. Builder and loader must match

- **Architecture:** the manifest's `arch`, as today.
- **Interpreter:** a new key `python` holds the builder's version. It explains a
  refusal, it does not decide one. The tree's digest covers the compiled files,
  so an interpreter that compiles to other bytes gives another digest and the
  load fails before any import, naming both versions.

This is a loss: today a module carries its interpreter's memory and loads in any
VM. With this change an upgrade that changes the bytecode asks for a new build of
each module. The `PYTHONHASHSEED=0` of builders stays, since the order of some
compiled constants depends on it.

## D6. Approvals

No change to what is shown or compared. The approver sees the digest of the
module file, and now that names wheels, lockfile and manifest, with no memory in
it. The memory differs at each load, but each is made from that file by the
approver's own host.

Within a VM the kernel compares the whole approval, and refuses with `ESTALE` if
the module was unloaded and loaded again meanwhile, even from the same file. The
digest in the table is still the host's word: the kernel does not see the file.

## D7. Review

`review` shows the manifest, the lockfile and each wheel's size and hash, checked.
It no longer lists the installed files, which would need unpacking. With
`--files` it asks the running VM: D2 up to the digest, then a save, from which
the host lists the files as today. `approve` signs without a VM. A manifest
that names a false tree digest can be signed, but never loads.

## D8. What was measured

A prototype on CI, x86_64 with KVM, one CPU; in a VM of 256 MiB for the small
package and 1 GiB for numpy. Two loads each on Firecracker and Cloud
Hypervisor for the small one, three each for numpy. The installed tree was
exactly the built module's in every case.

| Step, D2's way | Small package | numpy |
|---|---|---|
| Start to `ready` | 18 ms | 17 to 38 ms |
| Write the wheels | 0.4 to 2 ms | 1.3 to 1.5 s |
| Unpack, compile, `warm` | 10 to 12 ms | 1.2 to 1.5 s (compiling about 1.0) |
| Freeze | 0.2 to 2 ms | 2 ms |
| **Sum** | **about 30 ms** | **2.5 to 2.9 s** |
| `module load` today | 387 to 442 ms | 4.1 to 4.7 s |

What the figures leave out:

- the digest the script computes in step 3, and entering the table;
- numpy's import. The static interpreter cannot load its libraries, so it was
  installed but not imported, today's way and this one;
- AArch64;
- how much runners differ: another run, on slower ones, took 0.62 to 0.67 s for
  today's load of the small package. The table compares within one run.

Saved after the load, numpy's template is 130 MB, against 153 MB today.

**The change itself**, against main before it, release `rhizo`, both on the
same runner, medians. numpy is installed and not imported, as above.

| | x86_64, Firecracker | AArch64, emulated |
|---|---|---|
| Load, small package | 213 to 30 ms | 184 to 533 ms |
| Load, numpy | 2.05 to 2.40 s | 1.9 to 30.7 s |
| Build, small package | 659 to 862 ms | 1.37 to 1.99 s |
| Build, numpy | 8.4 to 12.8 s | 35.5 to 67.3 s |
| File, small package | 17.7 MB to 856 bytes | 17.2 MB to 857 bytes |
| File, numpy | 175 to 16.7 MB | 185 to 15.7 MB |

numpy got slower: main's load was already half of what the prototype was
compared with. What is bought is the file, 10 times smaller and with no memory
that a builder made. The slower build is its trial load (D3): of 10.6 s, 2.0 s
install the wheels again, 3.1 s save the cell before and after the import, and
0.6 s read those saves.

## D9. Lost alternatives

- *Put the files into a saved snapshot on the host.* The loading host saves its
  interpreter at `ready`, replaces the files section and loads the result. It works:
  no change to the kernel, and the tree is the same. But the save and load of the
  interpreter alone cost 0.9 to 1.4 s, and the host edits a snapshot. Writing
  into the running cell needs neither.
- *Ship the installed files.* numpy's took 68.2 MB against 16.7, and 2.9 to 3.3 s
  to load by editing a snapshot. Nothing ties them to the lockfile but the signer's word, and
  the `.pyc` files are believed. Shipping only sources would still leave the first.
- *Save the module at `ready`, before the warm-up* (this change's first
  version). The file still holds memory that a review cannot judge.
- *Compare the memory of two builds.* It differs by design: seeds, addresses,
  times.
- *Warm up at each `add`.* The same assurance, at the cost of the fast fork
  modules exist for.
