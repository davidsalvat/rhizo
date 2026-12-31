// Reads the marks of a model's text (Markdown's usual ones) into plain data,
// which `formatted.tsx` shows. It knows no HTML, and what it does not know
// stays as it was written. The text is a cell's, so whatever it is, reading
// takes time in proportion to its length: no mark is looked for twice.

export type Inline =
  | string
  | { kind: "strong"; of: Inline[] }
  | { kind: "em"; of: Inline[] }
  | { kind: "code"; text: string }
  | { kind: "link"; of: Inline[]; to: string }
  /** `path` is of the task's files. */
  | { kind: "picture"; says: string; path: string }
  | Math;

/** A formula in TeX, on lines of its own if it is `display`. */
export type Math = { kind: "math"; tex: string; display: boolean; source: string };

/** The longest formula: a longer one stays as it was written. */
export const MOST_TEX = 4000;

/** What a text may have in formulas for them to be drawn, in letters: a second
 * or two of a browser. */
const MOST_DRAWN = 40_000;

/** Whether what may be formulas in `text` is no more than that, with some
 * letters for each mark. */
export function fewFormulas(text: string): boolean {
  let all = 0;
  let last: { mark: string; end: number } | undefined;
  for (const { 0: mark, index } of text.matchAll(/\$\$?|\\[()[\]]|\n|$/g)) {
    // Only between dollars, one each side, may no line end.
    if (last && (mark !== "\n" || last.mark === "$")) {
      all += 10 + Math.min(index - last.end, MOST_TEX);
      last = undefined;
    }
    if (mark !== "\n" && !/[)\]]/.test(mark)) last = { mark, end: index + mark.length };
    if (all > MOST_DRAWN) return false;
  }
  return true;
}

/** What is in an item or a quote is read when it is shown. */
type Part =
  | { kind: "text" | "quote"; text: string }
  /** `of` is what it says it is of, and it is `open` while no line ends it. */
  | { kind: "code"; text: string; of: string; open: boolean }
  | { kind: "heading"; level: number; text: string }
  | { kind: "rule" }
  | { kind: "math"; tex: string }
  | { kind: "list"; first?: number; items: string[] }
  | { kind: "table"; rows: string[][] };

/** A part, with the text it was read from. */
export type Block = Part & { source: string };

/** How a drawing begins, whatever the block says that it is of: small models
 * write it as `json`, or as nothing. */
const DRAWING =
  /^\s*\{\s*"type"\s*:\s*"(?:(bar|line|point|heat)|(?:steps|guide|options|change|time|parts|play))"\s*,[^]*"(?:items|series|x)"\s*:/;

/** What the code `text` is of, as its block says or as it is. */
function kindOf(said: string, text: string): string {
  const drawing = DRAWING.exec(text);
  if (!drawing) return said;
  return drawing[1] ? "chart" : "figure";
}

const FENCE = /^ {0,3}(```+|~~~+)([^`]*)$/;
const HEADING = /^(#{1,6}) +(.*)$/;
const RULE = /^(?:-{3,}|\*{3,}|_{3,})$/;
const ITEM = /^( *)([-*+]|\d{1,9}[.)]) +(?=\S)/;
/** How a formula on lines of its own ends, by how it begins. */
const ENDS = { "\\[": /(?<!\\)\\\][.,;:]?$/, $$: /\$\$[.,;:]?$/ };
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
  const starts = new Map<RegExp, number>();
  /** The formula that begins with the line at `at`, up to a line that ends it. */
  const formula = (): { tex: string; after: number } | undefined => {
    const line = lines[at]!.trim();
    const begin = line.startsWith("\\[") ? "\\[" : line.startsWith("$$") ? "$$" : undefined;
    if (!begin) return undefined;
    const end = ENDS[begin];
    const first = line.slice(2);
    let last = at;
    if (!end.test(first)) {
      // The same end is found once for all that begin before it.
      last = Math.max(starts.get(end) ?? 0, at + 1);
      while (last < lines.length && !end.test(lines[last]!.trimEnd())) last++;
      starts.set(end, last);
    }
    if (last >= lines.length || last - at > MOST_TEX) return undefined;
    const all = [first, ...lines.slice(at + 1, last + 1)].join("\n").trimEnd();
    if (all.length > MOST_TEX) return undefined;
    // What ends the sentence goes with it, as in a printed one.
    const tex = all.replace(end, "") + (/[.,;:]$/.exec(all)?.[0] ?? "");
    const inner = begin === "$$" ? /\$\$/ : /(?<!\\)\\[[\]]/;
    return inner.test(tex) ? undefined : { tex, after: last + 1 };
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
      const open = at > lines.length;
      const text = code.join("\n");
      return { kind: "code", text, of: kindOf(fence[2]!.trim(), text), open };
    }
    const math = formula();
    if (math) {
      at = math.after;
      return { kind: "math", tex: math.tex };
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
          isTable(l, lines[at + 1]) ||
          formula()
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

/** Longest first paragraph that others are folded under, and longest rest that
 * is not worth folding, in characters. */
const FIRST = 400;
export const REST = 200;

/** The first paragraph of an answer and what comes after its first blank line,
 * if that can be folded: the paragraph is short text, and the rest is long, or
 * may yet be while it is `written`. */
export function outcome(text: string, written: boolean): [string, string] | undefined {
  const first = beginning(text);
  const rest = text.slice(first?.length).trim();
  if (!first || !rest || (rest.length <= REST && !written)) return undefined;
  return [first, rest];
}

/** Where a paragraph ends: a blank line, or one that begins a slide. */
const PARTED = /\n[^\S\n]*\n|\n(?=[ #*]*\[slide\])/i;

/** The first paragraph of `text`, if it is short text and in no slide. */
export function beginning(text: string): string | undefined {
  if (/^[ #*]*\[slide\]/i.test(text)) return undefined;
  const [first] = text.split(PARTED, 1);
  const all = first!.length <= FIRST ? blocks(first!) : [];
  return all.length === 1 && all[0]!.kind === "text" ? first : undefined;
}

type Open = { mark: string; of: Inline[] };

const TOKEN = /\\[!-/:-@[-`{-~]|`+|\*+|_+|\$+|!?\[|\]\(?|[^\\`*_$![\]]+|[^]/g;
/** What ends a formula within a line, by what begins it. */
const CLOSES = new Map([
  ["\\(", "\\)"],
  ["\\[", "\\]"],
  ["$$", "$$"],
  ["$", "$"],
]);
const WORD = /[\p{L}\p{N}]/u;

/** Whether `tex`, between two dollar signs, can be no money: "$5 and $10" is
 * not, nor "$5, or 10$". */
function isFormula(tex: string, before: string, after: string): boolean {
  if (/^\s|\s$|\n/.test(tex) || WORD.test(before) || WORD.test(after)) return false;
  return !/^[-+]?[.,]?\d/.test(tex) || /[\\^_]|^\d+$/.test(tex);
}

function add(to: Inline[], what: Inline) {
  if (typeof what === "string" && typeof to.at(-1) === "string") to[to.length - 1] += what;
  else if (what !== "") to.push(what);
}

/** An address of another place, which is no path of a file. */
const ELSEWHERE = /^(?:[a-z][a-z0-9+.-]*:|[/\\]{2}|#|$)/i;

/** The words of `parts` without their marks. */
const plain = (parts: Inline[]): string =>
  parts
    .map((p) =>
      typeof p === "string"
        ? p
        : p.kind === "code"
          ? p.text
          : p.kind === "math"
            ? p.source
            : p.kind === "picture"
              ? p.says
              : plain(p.of),
    )
    .join("");

/** The marks within a line or a paragraph. A mark is open once at most, so
 * there are never more than six, one in the other. */
export function inline(text: string): Inline[] {
  const tokens = [...text.matchAll(TOKEN)];
  /** For each run of backticks, the next one as long; for what begins a
   * formula, what ends it. */
  const twin = new Map<number, number>();
  const runs = new Map<string, number>();
  for (let i = tokens.length - 1; i >= 0; i--) {
    const [token] = tokens[i]!;
    if (token[0] !== "`" && token[0] !== "$" && !/^\\[()[\]]/.test(token)) continue;
    const next = runs.get(CLOSES.get(token) ?? token);
    if (next !== undefined) twin.set(i, next);
    runs.set(token, i);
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

  /** The formula that begins with token `i`. */
  const formula = (i: number): Math | undefined => {
    const [{ 0: begin, index }, to] = [tokens[i]!, tokens[twin.get(i) ?? tokens.length]];
    if (!to || !CLOSES.has(begin)) return undefined;
    const end = to.index + to[0].length;
    if (end - index > MOST_TEX) return undefined;
    const tex = text.slice(index + begin.length, to.index);
    if (begin === "$" && !isFormula(tex, text[index - 1] ?? "", text[end] ?? "")) return undefined;
    const display = begin === "$$" || begin === "\\[";
    return { kind: "math", tex, display, source: text.slice(index, end) };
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
    const math = formula(i);
    if (math) {
      add(top().of, math);
      skip = index + math.source.length;
    } else if (/^\\[()[\]]/.test(token)) add(top().of, token);
    else if (c === "\\" && token.length > 1) add(top().of, token[1]!);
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
      begin(token);
    } else if (c === "]" && (isOpen("[") || isOpen("!["))) {
      const to = token === "](" ? end(after) : 0;
      const mark = open.findLast((o) => o.mark.endsWith("["))!.mark;
      const of = close(mark);
      if (to > after && text[to] === ")") {
        const address = text.slice(after, to);
        const picture = mark === "![" && !ELSEWHERE.test(address);
        if (!picture) add(top().of, mark.slice(0, -1));
        add(
          top().of,
          picture
            ? { kind: "picture", says: plain(of), path: address }
            : { kind: "link", of, to: address },
        );
        skip = to + 1;
      } else {
        add(top().of, mark);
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
