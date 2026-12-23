# Design

## D1. Two saves, compared

The state at `ready` holds only what the builder's script did with pinned
wheels: no package code has run. The state saved after the warm-up is what
gets loaded. The host reads both from snapshots, with the kernel's own file
system code, and compares every path outside `/run/rhizo` (which the kernel
keeps) by kind and contents.

Lost alternatives:

- *Only recompute the digest of `site-packages` after the warm-up.* The
  digest would then be honest about what is loaded, but would attest the
  package's changes instead of the pinned wheels' files, and would say
  nothing of the standard library or `/app/rhizo_module.py`, which the
  package can write too.
- *Refuse only changes to installed files.* Any list of files that may change
  is a place to leave code. A package that must write when imported is built
  without `--import`.
- *Have the builder check itself after the warm-up.* The package shares its
  process.

## D2. Suspend before the token ends

At `ready` the script polls the proxy until its token is refused, and only
then imports the package. So the host suspends it first, saves it, ends the
token, then resumes it.

The builder goes on running between `ready` and the suspend, in a loop that
only two things end, and no package code runs before it ends:

- *A 403.* The proxy gives it only for a token that is not alive. The token
  lives until `Proxy::end`, called after the save, or until the build's time
  passes (one hour). In the second case it could die before the suspend, so
  `end` fails for a build past its time, and the build with it: a build whose
  `end` succeeds had a live token at the suspend.
- *`EACCES`.* The kernel gives it on a connection only where the cell's egress
  policy or the host's deny floor refuses the address. An index that cannot be
  reached does not cause it: the cell connects to the proxy alone, which
  answers `502` for an index that fails. A proxy that is gone refuses or
  resets, and the loop tries again. The floor is fixed at boot. What is left
  is the operator taking the builder's network away through the control socket
  in that moment (`rhizo policy`, or a suspend and resume of their own). They
  can load any module as they please, so this gives nobody anything new.

A resumed cell is no builder: its next connection gets `EACCES`, which the
script takes as the end of the build, like the 403.

## D3. The same digest

BLAKE2b-256 over the files of `site-packages` sorted by path, each as its
path, a NUL, its mode in octal as Python writes it, a NUL, its length and its
contents. The kernel keeps no modes: every file's is `0o644`. A name that is
not a file or directory fails the computation. So do files that add up to
more than a cell can hold, which only holes can.

## D4. What this does not prove

The memory a module is frozen with. The host shows that the files are the
pinned wheels' and that nothing but those files could feed the warm-up. It
does not show that the memory is what running them gives. Package code
that runs in the warm-up can leave memory that differs from what its files
suggest: a function patched after import, or a choice made on a random
number. `--twice` does not see it, because memory differs between builds by
design (seeds).

The smallest answer is to not ship that memory: save the module at `ready`,
the save this change already makes, and run the warm-up when the module is
loaded, before it is frozen as a template. What is loaded would then hold
only the interpreter's and the script's memory. The package's memory would
come, on the loading host, from files whose digest was reviewed. It costs one
warm-up per `module load`, not per `add`, so forking a module stays as fast.
It moves the untrusted code's first run to the loading host, inside a cell
with no network. It does not remove what the reviewed code itself does.
That needs a change of `module load` and of the module's file, and is left to
a change of its own.
