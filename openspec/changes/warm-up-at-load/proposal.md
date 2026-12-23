# Run a module's warm-up when it is loaded

## Why

A module is frozen after its warm-up: the memory that package code left is
part of the signed file. `host-computes-tree-digest` makes the host show that
the module's *files* are the pinned ones. Nobody can show that its *memory* is
what those files give. Package code may leave a function patched, or a choice
made on a random number, and a review of the files does not see it.

## What changes

- **`rhizo module build` saves the module before its warm-up:** suspended at
  `ready`, when only the builder's script has run. The host has that save
  already. It still runs the warm-up once, to refuse a package whose import
  fails or changes files, and throws that cell away.
- **The manifest says so** (`warm_up_at = "load"`), beside the packages to
  import, which it lists today.
- **`rhizo module load` runs the warm-up:** it loads the file as a suspended
  cell with no network, resumes it, waits for `warm`, checks that no file
  changed, freezes it and enters it in the table.
- **Files built before load as they do now**, shown as "memory not
  reproduced" by `module review` and `module list`.

## Cost

One warm-up per `module load`: the time of the package's imports. `add` and
fork copy the frozen template as before, so no path they use changes.

## Out of scope

The memory at `ready` itself: see D4 of the design.

## Impact

`cell-modules`; `cli/src/{build,review,module,module_cmd}.rs`. No kernel
change, no protocol or snapshot format change.
