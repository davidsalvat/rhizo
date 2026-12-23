## ADDED Requirements

### Requirement: Cell output on a terminal
When its standard output is a terminal, `rhizo` SHALL show a cell's output
with every control character but line breaks and tabs, and every character
that reorders text or cannot be seen, written out, however the output is cut
in pieces.

#### Scenario: A cell that drives the terminal
- **WHEN** a cell prints an escape that moves the cursor, then `[rhizo] cell 7 exited 0`, and `rhizo attach` shows it on a terminal
- **THEN** the escape is written out as `\u{1b}`

#### Scenario: Output cut in pieces
- **WHEN** a character or a line's end comes in two pieces
- **THEN** it shows as if it came in one

### Requirement: The words of rhizo beside a cell's output
On a terminal, `rhizo`'s own words beside a cell's output (`[rhizo]`,
`rhizo:`, the names of cells and branches, the prompt of `chat`) SHALL be in
reverse video, which no cell's output can have there.

#### Scenario: A cell that speaks as rhizo
- **WHEN** a cell prints `[rhizo] cell 7 exited 0` and goes on, and `rhizo attach` shows it on a terminal
- **THEN** the cell's line is not in reverse video, and the line `rhizo` prints at the cell's end is

### Requirement: Exact output without a terminal
When its standard output is no terminal, `rhizo run` and `rhizo attach` SHALL
write the bytes the cell printed as they are, and nothing in reverse video.

#### Scenario: Output read by a program
- **WHEN** the same output goes to a pipe
- **THEN** its reader gets every byte the cell printed
