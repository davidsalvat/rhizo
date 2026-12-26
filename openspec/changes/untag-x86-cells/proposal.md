# Change: Load each cell's tables without a tag on x86_64

## Why

On x86_64 the kernel will not rely on address-space tags (PCIDs) to keep
the translations of cells apart. The reason is recorded in the security
notes when they are published.

## What Changes

- On x86_64 PCIDs stay off: loading a cell's tables drops every translation
  of the CPU, as already on CPUs without PCIDs.
- The boot option `tags` turns them on, for measurements only.

## Impact

- Affected specs: `cells`
- Affected code: `init_tags` in `kernel/src/arch/x86_64/user.rs`, which
  decides it alone; the boot options.
- Cost: a switch between cells takes longer; times before and after are in
  the pull request.
- AArch64 keeps its tags (ASIDs), dropped on every CPU as a cell ends. It
  has not been checked on hardware for this change.
