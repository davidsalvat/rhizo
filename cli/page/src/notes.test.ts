import { expect, test } from "bun:test";
import { message, type Note } from "./notes.ts";

const note = (path: string, n: number, text: string, more: Partial<Note> = {}): Note => ({
  at: path,
  path,
  of: "is",
  n,
  line: `line ${n}`,
  text,
  ...more,
});

test("the message has the path, the line and the words of each note, in order", () => {
  const long = "x".repeat(201);
  const notes = [
    note("/b", 10, "Later.\nTwo lines. "),
    note("/b", 9, "First."),
    note("/b", 12, "Why did it go?", { of: "was" }),
    note("/c", 1, "  \n"),
    note("/a", 3, "Long.", { line: long }),
  ];
  expect(message(notes)).toBe(`Notes on your files:

/a, line 3:
> ${long.slice(1)}…
Long.

/b, line 12 as it was:
> line 12
Why did it go?

/b, line 9:
> line 9
First.

/b, line 10:
> line 10
Later.
Two lines.`);
});
