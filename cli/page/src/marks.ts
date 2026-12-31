// Reads the marks of a model's text (Markdown's usual ones) into plain data,
// which `formatted.tsx` shows. It knows no HTML, and what it does not know
// stays as it was written. The text is a cell's, so whatever it is, reading
// takes time in proportion to its length: no mark is looked for twice.

export type Inline =
  | string
  | { kind: "strong"; of: Inline[] }
  | { kind: "em"; of: Inline[] }
  | { kind: "code"; text: string }
  | { kind: "link"; of: Inline[]; to: string };

/** What is in an item or a quote is read when it is shown. */
type Part =
  | { kind: "text" | "code" | "quote"; text: string }
  | { kind: "heading"; level: number; text: string }
  | { kind: "rule" }
  | { kind: "list"; first?: number; items: string[] }
  | { kind: "table"; rows: string[][] };

/** A part, with the text it was read from. */
export type Block = Part & { source: string };

const FENCE = /^ {0,3}(```+|~~~+)([^`]*)$/;
const HEADING = /^(#{1,6}) +(.*)$/;
const RULE = /^(?:-{3,}|\*{3,}|_{3,})$/;
const ITEM = /^( *)([-*+]|\d{1,9}[.)]) +(?=\S)/;
const DASHES = /^:?-+:?$/;

function cells(line: string): string[] {
  const row = line
    .trim()
    .replace(/^\|/, "")
    .split(/(?<!\\)\|/);
  if (row.length > 1 && !row.at(-1)!.trim()) row.pop();
  // A row is one line, so models write a line's end in it as this tag.
  return row.map((cell) => cell.trim().replaceAll(/<br ?\/?>/gi, "\n"));
}

const isTable = (line: string, next = "") =>
  line.includes("|") && next.includes("-") && next.includes("|")
    ? cells(next).every((c) => DASHES.test(c)) && cells(line).length === cells(next).length
    : false;

const indent = (line: string) => line.length - line.trimStart().length;

/** The parts of `text`, one below the other. */
export function blocks(text: string): Block[] {
  const lines = text.split("\n");
  const all: Block[] = [];
  let at = 0;
  /** Takes lines while `goes`. */
  const take = (goes: (line: string) => boolean) => {
    const from = at;
    while (at < lines.length && goes(lines[at]!)) at++;
    return lines.slice(from, at);
  };
  const list = (marker: RegExpExecArray): Part => {
    const [, before, mark] = marker;
    const items: string[][] = [];
    const last = mark!.at(-1);
    for (; at < lines.length; at++) {
      const line = lines[at]!;
      const item = ITEM.exec(line);
      if (item && item[1]!.length <= before!.length) {
        if (item[2]!.at(-1) !== last) break;
        items.push([line.slice(item[0].length)]);
      } else if (!line.trim()) {
        // It goes on after an empty line only with more of the same.
        const next = lines[at + 1] ?? "";
        const more = ITEM.exec(next)?.[2]?.at(-1) === last || indent(next) > before!.length;
        if (!next.trim() || !more) break;
        items.at(-1)!.push("");
      } else if (indent(line) > before!.length) {
        items.at(-1)!.push(line.slice(Math.min(indent(line), marker[0].length)));
      } else break;
    }
    const first = /^\d/.test(mark!) ? parseInt(mark!) : undefined;
    return { kind: "list", first, items: items.map((i) => i.join("\n")) };
  };
  const next = (): Part => {
    const line = lines[at]!;
    const fence = FENCE.exec(line);
    if (fence) {
      at++;
      const end = fence[1]!;
      const code = take((l) => !(l.trim().startsWith(end) && !l.trim().replaceAll(end[0]!, "")));
      at++;
      return { kind: "code", text: code.join("\n") };
    }
    const heading = HEADING.exec(line);
    if (heading) {
      at++;
      return { kind: "heading", level: heading[1]!.length, text: heading[2]! };
    }
    if (RULE.test(line.trim())) {
      at++;
      return { kind: "rule" };
    }
    if (line.startsWith(">")) {
      const quote = take((l) => l.startsWith(">"));
      return { kind: "quote", text: quote.map((l) => l.replace(/^> ?/, "")).join("\n") };
    }
    const item = ITEM.exec(line);
    if (item) return list(item);
    if (isTable(line, lines[at + 1])) {
      const [head, , ...rows] = take((l) => l.includes("|"));
      return { kind: "table", rows: [head!, ...rows].map(cells) };
    }
    const from = at++;
    take(
      (l) =>
        !(
          !l.trim() ||
          l.startsWith(">") ||
          [FENCE, HEADING, ITEM].some((mark) => mark.test(l)) ||
          RULE.test(l.trim()) ||
          isTable(l, lines[at + 1])
        ),
    );
    return { kind: "text", text: lines.slice(from, at).join("\n") };
  };
  while (at < lines.length) {
    if (!lines[at]!.trim()) {
      at++;
      continue;
    }
    const from = at;
    all.push({ ...next(), source: lines.slice(from, at).join("\n") });
  }
  return all;
}

type Open = { mark: string; of: Inline[] };

const TOKEN = /\\[!-/:-@[-`{-~]|`+|\*+|_+|!?\[|\]\(?|[^\\`*_![\]]+|[^]/g;
const WORD = /[\p{L}\p{N}]/u;

function add(to: Inline[], what: Inline) {
  if (typeof what === "string" && typeof to.at(-1) === "string") to[to.length - 1] += what;
  else if (what !== "") to.push(what);
}

/** The marks within a line or a paragraph. A mark is open once at most, so
 * there are never more than five, one in the other. */
export function inline(text: string): Inline[] {
  const tokens = [...text.matchAll(TOKEN)];
  /** For each run of backticks, the next one as long. */
  const twin = new Map<number, number>();
  const runs = new Map<number, number>();
  for (let i = tokens.length - 1; i >= 0; i--) {
    const [token] = tokens[i]!;
    if (token[0] !== "`") continue;
    const next = runs.get(token.length);
    if (next !== undefined) twin.set(i, next);
    runs.set(token.length, i);
  }
  const open: Open[] = [{ mark: "", of: [] }];
  const top = () => open.at(-1)!;
  /** Closes down to `mark`; what was open in it was no mark. */
  const close = (mark: string): Inline[] => {
    for (;;) {
      const last = open.pop()!;
      if (last.mark === mark) return last.of;
      add(top().of, last.mark);
      for (const inner of last.of) add(top().of, inner);
    }
  };
  const isOpen = (mark: string) => open.some((o) => o.mark === mark);
  const begin = (mark: string) => {
    if (isOpen(mark)) {
      const inner = close(mark);
      add(top().of, mark);
      for (const what of inner) add(top().of, what);
    }
    open.push({ mark, of: [] });
  };
  /** The end of an address that starts at `from`: the first character that
   * cannot be in one. */
  const STOP = /[\s()<>[\]]/g;
  let stop = -1;
  const end = (from: number) => {
    if (stop < from) {
      STOP.lastIndex = from;
      stop = STOP.exec(text)?.index ?? text.length;
    }
    return stop;
  };

  let skip = 0;
  for (let i = 0; i < tokens.length; i++) {
    const { 0: token, index } = tokens[i]!;
    const after = index + token.length;
    if (index < skip) {
      // The text after an address, in one token with its end.
      if (after > skip) add(top().of, text.slice(skip, after));
      continue;
    }
    const c = token[0]!;
    if (c === "\\" && token.length > 1) add(top().of, token[1]!);
    else if (c === "`" && twin.has(i)) {
      const to = tokens[twin.get(i)!]!;
      add(top().of, { kind: "code", text: text.slice(after, to.index).replace(/^ (.+) $/s, "$1") });
      skip = to.index + token.length;
    } else if (c === "*" || c === "_") {
      const [left, right] = [text[index - 1] ?? " ", text[after] ?? " "];
      const within = c === "_" && WORD.test(left) && WORD.test(right);
      let n = token.length;
      if (!within && /\S/.test(left))
        for (;;) {
          const mark = open.findLast((o) => o.mark[0] === c && o.mark.length <= n)?.mark;
          if (!mark) break;
          const of = close(mark);
          add(top().of, { kind: mark.length > 1 ? "strong" : "em", of });
          n -= mark.length;
        }
      if (!within && n && n <= 3 && /\S/.test(right)) {
        if (n > 1) begin(c + c);
        if (n % 2) begin(c);
      } else add(top().of, c.repeat(n));
    } else if (token.endsWith("[")) {
      add(top().of, token.slice(0, -1));
      begin("[");
    } else if (c === "]" && isOpen("[")) {
      const to = token === "](" ? end(after) : 0;
      const of = close("[");
      if (to > after && text[to] === ")") {
        add(top().of, { kind: "link", of, to: text.slice(after, to) });
        skip = to + 1;
      } else {
        add(top().of, "[");
        for (const what of of) add(top().of, what);
        add(top().of, token);
      }
    } else add(top().of, token);
  }
  while (open.length > 1) {
    const { mark } = top();
    const of = close(mark);
    add(top().of, mark);
    for (const what of of) add(top().of, what);
  }
  return open[0]!.of;
}
