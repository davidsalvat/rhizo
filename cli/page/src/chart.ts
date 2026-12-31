/** The data of a chart, as a model writes it in a block of its answer (design
 * D2 of `draw-answers`), and where its marks go. */

export type Chart = {
  type: "bar" | "line" | "point" | "heat";
  title: string;
  unit: string;
  /** Names, or for lines and points numbers. */
  x: string[] | number[];
  /** Of a heat map each is a row. Of bars, one may be a line over them. */
  series: { name: string; y: (number | null)[]; line?: true }[];
  /** Each on the one before it, as parts of a whole. */
  stack?: true;
  /** What `x` and the values are. */
  axes?: [string, string];
  /** The place in `x` that the answer is about. */
  look?: number;
  /** What there is to say of places in `x`. */
  notes?: Map<number, string>;
};

export const MOST_CHART = 16 << 10;
export const MOST_VALUES = 200;
const MOST_SERIES = 6;
/** Of points, any two of which may come together: more colours cannot be told
 * apart by everybody. */
const MOST_POINTS = 3;
/** Of a heat map: the days of a month. */
const MOST_ROWS = 31;
const MOST_NAME = 200;

const isList = (of: unknown): of is unknown[] =>
  Array.isArray(of) && of.length > 0 && of.length <= MOST_VALUES;
/** Further than any quantity, and near enough to add and take away. */
const isNumber = (of: unknown): of is number => typeof of === "number" && Math.abs(of) <= 1e100;
const isName = (of: unknown): of is string => typeof of === "string" && of.length <= MOST_NAME;

/** The chart that `text` says, or nothing if it is none within the bounds. */
export function chart(text: string): Chart | undefined {
  if (text.length > MOST_CHART) return undefined;
  let of;
  try {
    of = JSON.parse(text);
  } catch {
    return undefined;
  }
  if (typeof of !== "object" || of === null) return undefined;
  const { type, title = "", unit = "", x, series } = of;
  if (type !== "bar" && type !== "line" && type !== "point" && type !== "heat") return undefined;
  if (!isName(title) || !isName(unit) || !isList(x) || !isList(series)) return undefined;
  if (series.length > (type === "point" ? MOST_POINTS : type === "heat" ? MOST_ROWS : MOST_SERIES))
    return undefined;
  const numbers = x.every(isNumber);
  if (!numbers && !x.every((v) => isName(v) || isNumber(v))) return undefined;
  const read: Chart["series"] = [];
  for (const one of series) {
    if (typeof one !== "object" || one === null) return undefined;
    const { name = "", y, type: as } = one as { name?: unknown; y?: unknown; type?: unknown };
    if (!isName(name) || !isList(y) || y.length !== x.length) return undefined;
    if (!y.every((v) => v === null || isNumber(v))) return undefined;
    read.push({ name, y, ...(type === "bar" && as === "line" && { line: true }) });
  }
  if (!read.some((s) => s.y.some((v) => v !== null))) return undefined;
  // Bars that are all lines are a line.
  const lines = read.every((s) => s.line);
  if (lines) for (const s of read) delete s.line;
  // Parts below 0 make no whole.
  const parts = read.filter((s) => !s.line);
  const stack =
    of.stack === true &&
    (type === "bar" || type === "line") &&
    parts.length > 1 &&
    parts.every((s) => s.y.every((v) => v === null || v >= 0));
  const names = x.map(String);
  // What is added to a chart is left out if it is wrong: the chart is not.
  const { axes, look } = of;
  const place = isName(look) || isNumber(look) ? names.indexOf(String(look)) : -1;
  const notes = new Map<number, string>();
  if (typeof of.notes === "object" && of.notes !== null)
    for (const [name, note] of Object.entries(of.notes)) {
      const at = names.indexOf(name);
      if (at >= 0 && isName(note) && note.trim()) notes.set(at, note);
    }
  return {
    ...(Array.isArray(axes) &&
      axes.length === 2 &&
      axes.every(isName) && { axes: [axes[0], axes[1]] as [string, string] }),
    ...(place >= 0 && { look: place }),
    ...(notes.size > 0 && { notes }),
    ...(stack && { stack }),
    type: lines ? "line" : type,
    title,
    unit,
    x: numbers && type !== "bar" && type !== "heat" ? x : x.map(String),
    series: read,
  };
}

/** The ends of an axis that has all of `values`, and the round numbers
 * between them, about `parts` of them. */
export function axis(
  values: number[],
  zero: boolean,
  parts = 5,
): { from: number; to: number; at: number[] } {
  let from = Math.min(...values, ...(zero ? [0] : []));
  let to = Math.max(...values, ...(zero ? [0] : []));
  if (from === to) {
    // One value alone is in the middle, or over the 0 of its bar.
    const by = Math.abs(from) || 1;
    [from, to] = zero ? [0, 1] : [from - by, to + by];
  }
  const rough = (to - from) / parts;
  const ten = 10 ** Math.floor(Math.log10(rough));
  const step = ten * ([1, 2, 5].find((m) => m * ten >= rough * 0.999) ?? 10);
  const first = Math.floor(from / step);
  // Numbers so near each other that no step parts them have the ends only.
  const many = Math.min(Math.ceil(to / step) - first, 8);
  const at = Array.from({ length: many + 1 }, (_, i) => {
    const value = (first + i) * step;
    // Without the last digit's noise of 3 * 0.1.
    return Number(value.toPrecision(12));
  });
  return { from: Math.min(from, at[0]!), to: Math.max(to, at.at(-1)!), at: [...new Set(at)] };
}

/** `value` as it is read: in full, or by its powers of ten if that is long. */
export function shown(value: number): string {
  const size = Math.abs(value);
  const powers = size !== 0 && (size >= 1e15 || size < 1e-6);
  return value.toLocaleString(undefined, {
    maximumSignificantDigits: 12,
    ...(powers && { notation: "scientific", maximumSignificantDigits: 6 }),
  });
}

/** `value` in little room, for an axis that reaches `most`. */
export function short(value: number, most: number): string {
  if (most < 1e4 || most >= 1e15) return shown(value);
  return value.toLocaleString(undefined, { notation: "compact", maximumSignificantDigits: 4 });
}

/** Where each value of `of` begins and ends, one on the other if they are
 * stacked. */
export function spans(of: Chart): ([number, number] | undefined)[][] {
  const at = of.x.map(() => 0);
  return of.series.map((s) =>
    s.y.map((v, i) => {
      if (!of.stack || s.line) return v === null ? undefined : [0, v];
      const from = at[i]!;
      at[i] = from + (v ?? 0);
      // A missing part leaves no hole in an area.
      return v === null && of.type === "bar" ? undefined : [from, at[i]!];
    }),
  );
}

/** Where value `i` of `y` stands among the others, if there are enough of them
 * to ask. */
export function standing(y: (number | null)[], i: number): string {
  const all = y.filter((v) => v !== null);
  const value = y[i];
  if (value === null || value === undefined || all.length < 4) return "";
  const above = all.filter((v) => v > value).length;
  if (all.every((v) => v === value)) return "";
  if (above === 0) return `the highest of ${all.length}`;
  if (!all.some((v) => v < value)) return `the lowest of ${all.length}`;
  return `number ${above + 1} of ${all.length}`;
}

/** How much value `i` of `y` changed from the one before it. */
export function change(y: (number | null)[], i: number): string {
  const [before, now] = [y[i - 1], y[i]];
  if (typeof before !== "number" || typeof now !== "number" || before <= 0 || now < 0) return "";
  const by = (now / before - 1) * 100;
  if (Math.abs(by) < 0.05) return "as the one before";
  const size = shown(Number(Math.abs(by).toPrecision(2)));
  return `${size} % ${by > 0 ? "more" : "less"} than the one before`;
}
