// Two texts beside each other, line by line.

/** A line of a text, and its number there. */
type Line = { n: number; text: string };

/** What was and what is: a line that stayed is in both. */
export type Row = { was?: Line; is?: Line; same: boolean };

/** Most pairs of lines that are compared: past that, all between the first
 * and the last change is shown as changed. */
const MOST = 4_000_000;

/** The lines of a text: the end of the last one begins no other. */
export function lines(text: string): string[] {
  const all = text.split("\n");
  if (all.at(-1) === "") all.pop();
  return all;
}

export function compare(before: string, after: string): Row[] {
  const [was, is] = [lines(before), lines(after)];
  let from = 0;
  while (from < was.length && from < is.length && was[from] === is[from]) from++;
  let [a, b] = [was.length, is.length];
  while (a > from && b > from && was[a - 1] === is[b - 1]) [a, b] = [a - 1, b - 1];

  const line = (of: string[], i: number): Line => ({ n: i + 1, text: of[i]! });
  const same = (i: number, j: number): Row => ({ was: line(was, i), is: line(is, j), same: true });
  const rows: Row[] = [];
  for (let i = 0; i < from; i++) rows.push(same(i, i));

  // The longest that both have in what is between: `longest` of the lines
  // from `i` and from `j` on.
  const [height, width] = [a - from, b - from + 1];
  const known = height * width <= MOST;
  const longest = new Uint32Array(known ? (height + 1) * width : 0);
  if (known)
    for (let i = a - 1; i >= from; i--)
      for (let j = b - 1; j >= from; j--) {
        const at = (i - from) * width + (j - from);
        longest[at] =
          was[i] === is[j]
            ? longest[at + width + 1]! + 1
            : Math.max(longest[at + width]!, longest[at + 1]!);
      }

  let [gone, come]: [Line[], Line[]] = [[], []];
  // What went and what came in its place are beside each other.
  const changed = () => {
    for (let k = 0; k < Math.max(gone.length, come.length); k++)
      rows.push({ was: gone[k], is: come[k], same: false });
    [gone, come] = [[], []];
  };
  let [i, j] = [from, from];
  while (i < a || j < b) {
    const at = (i - from) * width + (j - from);
    if (known && i < a && j < b && was[i] === is[j]) {
      changed();
      rows.push(same(i++, j++));
    } else if (j === b || (i < a && (!known || longest[at + width]! >= longest[at + 1]!)))
      gone.push(line(was, i++));
    else come.push(line(is, j++));
  }
  changed();
  for (; i < was.length; i++, j++) rows.push(same(i, j));
  return rows;
}

/** `rows` in parts: those that stayed and are `far` from every change are
 * apart. */
export function parts(rows: Row[], far = 3): { rows: Row[]; apart: boolean }[] {
  const near = new Uint8Array(rows.length);
  rows.forEach((row, at) => {
    if (!row.same) near.fill(1, Math.max(0, at - far), at + far + 1);
  });
  const all: { rows: Row[]; apart: boolean }[] = [];
  rows.forEach((row, at) => {
    const apart = !near[at];
    const last = all.at(-1);
    if (last?.apart === apart) last.rows.push(row);
    else all.push({ rows: [row], apart });
  });
  return all;
}
