# Make a cell's output safe on a terminal

## Why

`rhizo run`, `attach`, `chat` and `run python-agent` write what a cell printed to
the terminal byte for byte. A cell can move the cursor, erase what `rhizo`
said, set the clipboard on terminals that allow it, or print a line that reads
as `rhizo`'s own: `[rhizo] cell 7 exited 0`, or another branch's name in a
chat. The operator approves modules and reads errors on that terminal.

Apart from that, a control socket takes the umask's permissions between its
bind and the change of its mode.

## What Changes

- On a terminal, a cell's control characters, and those that reorder text or
  cannot be seen, are written as `\u{...}`, as names of cells already are. Line
  breaks and tabs stay.
- On a terminal, `rhizo`'s words around a cell's output (`[rhizo]`, `rhizo:`,
  the names of cells and branches, the chat's prompt) are in reverse video.
- Anywhere else (a pipe, a file) every byte stays as it was, so
  `rhizo attach <id> | cat` is the explicit way to raw output.
- A control socket is its user's alone from its bind.

## Out of scope

- A terminal a cell drives itself: `attach` gives a cell no typed bytes.

## Impact

- Specs: `control-plane` (a new requirement).
- Code: `cli/src/screen.rs` (new) and what prints a cell's output. No kernel
  code.
- Colours and progress bars that return the carriage show as `\u{1b}[...` and
  `\u{d}` on a terminal, unless piped through `cat`.
