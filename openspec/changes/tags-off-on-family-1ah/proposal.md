# Change: tags-off-on-family-1ah

## Why
Address-space tags stay off on AMD family 1Ah under a hypervisor; the reason
is recorded in the security notes when they are published.

## What changes
- `CR4.PCIDE` is never turned on there, on any CPU, so every load of a
  cell's tables flushes the translations of the one before.
- The kernel says at boot when address-space tags are off.

## What does not
- Other CPUs keep their tags, and there is no option to turn them back on.
