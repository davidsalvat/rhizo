# Design

## D1. What is in the list, and in what order

| Order | What | Its reason, as the row says it | It goes when |
|---|---|---|---|
| 1 | A module that a cell asks for | "asks for module NAME" | it is approved or denied, or the cell ends |
| 2 | A cell outside the rules of its group | "a cell is outside the rules of GROUP" | it is answered, or its day is over |
| 3 | A task whose agent did not start | why, in the server's words | it starts, or is deleted |
| 4 | A task whose agent ended | "its agent ended" | the task is opened, or deleted |
| 5 | An answer not seen | "answered" | the task is opened |

The first two hold up an agent that could go on, the third keeps a message, and
the last two only wait to be read. Within a row of the table, what has waited
longest is first. A task has one row, for the first that applies. An idea set
aside has none.

**Considered: one number for urgency**, made of the kind and the time. Nobody
could say why one row is above another, and rows would change places by
themselves while one reaches for them.

## D2. Where the time comes from

The server knows when a turn ended, an agent ended or did not start, and when
it first saw a request for a module. It sends that with the task. Whether an
answer was seen is known to each browser, as today, so the page makes the list
from both and the server keeps no list. After `rhizo web` starts again, a
request for a module counts from then, and its row says "at least".

## D3. How it looks

A part above the tasks with its count, open when there is something in it and
one line, "Nothing needs you", when there is not. The rows are those of the task
list, in both modes, with an icon for each kind and its words. A row that
appears goes to its place without moving the focus; none moves while the
pointer or the focus is on the list. On a phone the count is on the button that
opens the tasks. All of it works by keyboard.

Names and reasons can be a cell's text: they are shown as text, cut to a line,
never as marks (`add-web-chat`, D7).

## D4. Modules approved from the page

The server asks the kernel for what waits every two seconds, while a page is
open. The task is that of the cell that asks, or of the nearest cell above it
that is a task's. A request of a cell of no task has a row without a task: it
waits for the operator all the same.

Opened, a request shows every field that `rhizo approvals` does, in the server's
words, with its code. Approving is administration (`add-web-models`, D2): only
from this computer, asked once more, recorded before it is done. The page sends
the code of what was read. The server compares it with what waits now, and gives
the kernel the whole of what was shown, as `rhizo approve` does, so what changed
meanwhile is not approved. Denying takes one press, and is recorded too.

Who may not administer sees the row and is told that it is approved from the
computer where `rhizo web` runs.

**Considered: a yes in the row itself.** It would be given without reading what
it grants.

**Considered: only naming `rhizo approve` in the row.** It is less work, and the
user leaves the page for each one.
