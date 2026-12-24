# Say what a refused fork needs

## Why

In a default VM `/fork 2` of `rhizo chat` leaves about 3 MiB, so a third or
fourth branch is soon refused. The refusal says "not enough memory: the
children do not fit": not how much is missing, nor what to do.

## What changes

- The kernel's refusal names the memory the children need, for all and for
  each, and what is left.
- `rhizo chat` adds what helps: fewer branches, or `rhizo up --memory`.

A fork refused for another reason than its limits' memory (sockets, cells, the
kernel's own memory) keeps today's text: these figures would mislead.

## Impact

`control-plane`; `kernel/src/control.rs`, `cli/src/chat.rs`. Text only: no
protocol change, no work on a fork that succeeds.
