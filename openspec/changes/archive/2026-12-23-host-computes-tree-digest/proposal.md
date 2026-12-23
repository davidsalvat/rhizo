# The host computes a module's tree digest from the module's files

## Why

A builder prints its installed tree's digest, then `ready`, then imports the
package (the warm-up), and only then is it frozen and saved. The host writes
the printed text into the manifest, and `module build --twice` compares two
such texts. `module review` checks the lockfile's digest and never the
tree's. A package whose import changes a file after `ready` therefore gets a
signed module whose files are not the ones its manifest attests, and two
builds still agree.

## What changes

- `rhizo module build` suspends the builder at `ready`, saves it, and reads
  its files itself. After the warm-up it saves the frozen builder, which is
  the module, and compares every file with those at `ready`. Any difference
  fails the build, naming the paths.
- `tree_digest` is computed by the host from the module's own files. Its
  definition does not change, so modules built before keep theirs. The digest
  the builder prints is only shown.
- `--twice` compares the two digests the host computed.
- `rhizo module review`, and so `approve`, computes the digest again and
  refuses a module whose manifest names another.
- Resuming the builder also takes its network away before any package code
  runs: a resumed cell is no builder (`add-cell-modules`), so the proxy is in
  its deny floor again.

## What stays unproved

The module's frozen memory. See `design.md`, D4.

## Impact

`cell-modules` (one requirement modified), `cli/src/build.rs`,
`cli/src/review.rs`, `cells/python/rhizo_build.py`. No kernel, format or
protocol change. A build takes one more save per builder. A package that
writes files when imported can no longer be built with that import.
