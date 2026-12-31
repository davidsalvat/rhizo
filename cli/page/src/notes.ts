// Notes on lines of a task's files, which its agent gets as one message.

export type Note = {
  /** The file, as the server names it and as it is shown. */
  at: string;
  path: string;
  /** Whether the line is of the file as it was, or as it is. */
  of: "was" | "is";
  n: number;
  /** What the line says: it may be elsewhere once the agent looks. */
  line: string;
  text: string;
};

export function sameLine(a: Note, b: Note): boolean {
  return a.at === b.at && a.of === b.of && a.n === b.n && a.line === b.line;
}

/** Most of a line that is quoted. */
const QUOTED = 200;

/** Where a note is. */
export function place(note: Note): string {
  return `${note.path}, line ${note.n}${note.of === "was" ? " as it was" : ""}`;
}

/** Those with words in them, in the order of the files. */
export function written(notes: Note[]): Note[] {
  const order = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);
  return notes
    .filter((note) => note.text.trim())
    .toSorted((a, b) => order(a.path, b.path) || order(b.of, a.of) || a.n - b.n);
}

export function message(notes: Note[]): string {
  const each = written(notes).map((note) => {
    const line = note.line.length > QUOTED ? `${note.line.slice(0, QUOTED)}…` : note.line;
    return `${place(note)}:\n> ${line}\n${note.text.trim()}`;
  });
  return ["Notes on your files:", ...each].join("\n\n");
}
