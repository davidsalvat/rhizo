# Design

## D1. The host records files

Only `rhizo` knows the file and has its bytes, so it hashes them and appends
to the log with `append_host`, as `module approve` does. A diff is recorded by
the digest of the file itself, which is the one the save recorded and the one
its next diff names as base, not by the digest of what is rebuilt from it.

## D2. Order

- **Save:** the record is written and synced, then the file. If `rhizo` ends
  in between, the log names a file that is not there. A log that cannot be
  written stops the save.
- **Load:** the record names the cells made, which are known only after the
  kernel answers, so it comes last. If `rhizo` ends in between, the cells are
  there and only the kernel's own record of a cell made says so, without the
  file. If the log cannot be written, `rhizo load` fails and names the cells.

Rejected for a load: a second record before the bytes are sent. It would
close that gap for `rhizo` alone, while anyone able to end it at that moment
can also use the socket without it.
