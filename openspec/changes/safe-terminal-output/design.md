# Design

## D1. Mark `rhizo`'s words, not the cell's

A prefix on each line of a cell fails when a long line wraps: the cell picks
what falls at the start of the next row. Refusing lines that start with
`[rhizo]` fails to letters that look alike. Reverse video needs an escape, and
no escape of a cell reaches the terminal, so what looks like `rhizo` is
`rhizo`. The cell's text can also be copied as it is.

A terminal without reverse video shows the escape itself; the mark still
tells the two apart.

## D2. Raw output is a pipe, not an option

`rhizo attach 7 | cat` shows the exact bytes, and the keys still work, as
they are read from the standard input. An `--raw` option would do the same with
more code. The help of `attach` says so.

## D3. Pieces

Output comes in frames that may end inside a character or between a carriage
return and its newline. Those bytes, three at most, wait for the next piece or
the cell's end; all the rest shows at once, a prompt without a newline
included.

## D4. The umask around the socket's bind

The umask is the process's: for that moment a file another thread makes is its
user's alone too, which is harmless. The mode is then set to 0600 as before.
