# Ship a module's wheels and make its memory at load

## Why

A module is frozen after its warm-up: the memory that package code left is
part of the signed file. `host-computes-tree-digest` makes the host show that
the module's *files* are the ones the builder installed. Nobody can show that
its *memory* is what those files give. Package code may leave a function
patched, and a file made by hand can hold any memory at all.

Its compiled files are not safe either. Python runs a `.pyc` in
`unchecked-hash` mode whatever its source says, so a file made by hand can
show harmless sources and run others. The review lists both and cannot tell.

## What changes

- **`rhizo module build` writes wheels:** the lockfile, the pinned wheels and
  the manifest. No memory, no installed files, nothing of the builder.
- **`rhizo module load` makes the module on its own interpreter:** it starts
  one in a cell with no network, writes the wheels into it, has them unpacked
  and compiled there, checks the tree's digest, imports the packages, freezes
  the cell and enters it in the table.
- **The host checks each wheel against the lockfile**, so a file made by hand
  cannot name one package and carry another.
- **Files built before load as they do now**, and the review says that their
  memory is taken on trust.

## Cost

Measured on a prototype, KVM on CI's runners:

| | Module file | `module load` |
|---|---|---|
| Small package, today | 17.6 MB | 0.39 to 0.44 s |
| Small package, wheels | about 1 KB | 0.03 s |
| numpy, today | 153.3 MB | 4.1 to 4.7 s |
| numpy, wheels | 16.7 MB | 2.5 to 2.9 s |

`add` and fork copy the frozen template as before: no path they use changes.
The design says what these figures leave out.

## Out of scope

- Modules of another kind: a cell saved as a module still holds memory.
- One file for every architecture.

## Depends on

`finite-default-limits`, for the memory of a load.

## Impact

`cell-modules`; `cli/src/{build,review,module,module_cmd}.rs`,
`cells/python/rhizo_build.py`. No kernel change, no protocol or snapshot
format change.
