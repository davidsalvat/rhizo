# Tasks

- [x] 1.1 `cli/src/screen.rs` and the commands that show a cell's output.
  Verify with host tests of what a screen shows: escapes, C1 controls, broken
  and reordered text, every split in two pieces, a prompt without a newline,
  and exact bytes without a terminal; and by hand on a pty and on a pipe.
- [x] 1.2 The umask around the bind of control sockets. Verify that the tests
  of `scope::listen` pass.
