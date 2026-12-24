# Proposal: skip-idle-save

## Why

`rhizo module build` loads the module once before it writes it, and saves that
cell before and after the import to find files the import changed. A module
built without `--import` imports nothing, so the second save compares equal
files: 1.7 s of the 10.6 s that numpy takes to build.

`rhizo module review --files` installs the module's wheels in a cell too, with
60 s that nobody can raise. On an emulated CPU numpy needs half of them.

## What changes

- A build without `--import` saves its trial load once.
- `rhizo module review --files` takes `--deadline`, as `module load` does.

## Impact

- Spec: `cell-modules`.
- Code: `cli/src/{build,args,module_cmd}.rs`, `cells/python/rhizo_build.py`.
- No kernel, protocol or file format change.
