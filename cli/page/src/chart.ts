/** The data of a chart, as a model writes it in a block of its answer (design
 * D2 of `draw-answers`), and where its marks go. */

export type Chart = {
  type: "bar" | "line" | "point";
  title: string;
  unit: string;
  /** Names, or for lines and points numbers. */
  x: string[] | number[];
  series: { name: string; y: (number | null)[] }[];
};

export const MOST_CHART = 16 << 10;
export const MOST_VALUES = 200;
const MOST_SERIES = 6;
/** Of points, any two of which may come together: more colours cannot be told
 * apart by everybody. */
const MOST_POINTS = 3;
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
  if (type !== "bar" && type !== "line" && type !== "point") return undefined;
  if (!isName(title) || !isName(unit) || !isList(x) || !isList(series)) return undefined;
  if (series.length > (type === "point" ? MOST_POINTS : MOST_SERIES)) return undefined;
  const numbers = x.every(isNumber);
  if (!numbers && !x.every((v) => isName(v) || isNumber(v))) return undefined;
  const read: Chart["series"] = [];
  for (const one of series) {
    if (typeof one !== "object" || one === null) return undefined;
    const { name = "", y } = one as { name?: unknown; y?: unknown };
    if (!isName(name) || !isList(y) || y.length !== x.length) return undefined;
    if (!y.every((v) => v === null || isNumber(v))) return undefined;
    read.push({ name, y });
  }
  if (!read.some((s) => s.y.some((v) => v !== null))) return undefined;
  return {
    type,
    title,
    unit,
    x: numbers && type !== "bar" ? x : x.map(String),
    series: read,
  };
}

/** The ends of an axis that has all of `values`, and the round numbers
 * between them. */
export function axis(values: number[], zero: boolean): { from: number; to: number; at: number[] } {
  let from = Math.min(...values, ...(zero ? [0] : []));
  let to = Math.max(...values, ...(zero ? [0] : []));
  if (from === to) {
    // One value alone is in the middle, or over the 0 of its bar.
    const by = Math.abs(from) || 1;
    [from, to] = zero ? [0, 1] : [from - by, to + by];
  }
  const rough = (to - from) / 5;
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
