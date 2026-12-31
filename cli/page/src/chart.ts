/** The data of a chart, as a model writes it in a block of its answer (design
 * D2 of `draw-answers`), and where its marks go. */

import { parsed } from "./json.ts";

export type Chart = {
  type: "bar" | "line" | "point" | "heat";
  title: string;
  unit: string;
  /** Names, or for lines and points numbers. */
  x: string[] | number[];
  /** Of a heat map each is a row. Of bars, one may be a line over them. */
  series: {
    name: string;
    y: (number | null)[];
    line?: true;
    /** On an axis of its own, at the right. */
    right?: true;
    /** What its values are, if not what the others are. */
    unit?: string;
    /** The one asked for, by its place in [`COLOUR_NAMES`]. */
    colour?: number;
  }[];
  /** Each in parts of its first value, which is 100. */
  index?: true;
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

/** What a series may be told to be drawn in, each in the place of its colour. */
const COLOUR_NAMES = "none blue orange teal amber pink green red".split(" ").slice(1);

/** The place of the colour of each series: what was asked for, and for the
 * others the first ones that are left. */
export function colours({ series }: Chart): number[] {
  const asked = new Set(series.map((s) => s.colour));
  const left = COLOUR_NAMES.map((_, i) => i).filter((i) => !asked.has(i));
  return series.map((s) => s.colour ?? left.shift()!);
}

/** The highest of each series, by its size. */
const sizes = ({ series }: Chart) =>
  series.map((s) => Math.max(...s.y.map((v) => Math.abs(v ?? 0))));

/** Whether each series may have a scale of its own. */
export const isParted = (of: Chart) => of.type === "line" && !of.stack && of.series.length > 1;
/** Whether each may begin at 100. */
export const isIndexed = (of: Chart) =>
  isParted(of) && of.series.every((s) => (s.y.find((v) => v !== null) ?? 0) > 0);

/** The ways to see lines of different sizes together. */
export type Way = "one" | "two" | "index";

/** The way that `of` was written in. Lines so far apart that some would be flat
 * have two scales, though nobody asked for them. */
export function wayOf(of: Chart): Way {
  if (of.index) return "index";
  if (of.series.some((s) => s.right)) return "two";
  const all = sizes(of);
  const flat = isParted(of) && Math.min(...all) > 0 && Math.max(...all) >= 20 * Math.min(...all);
  return flat ? "two" : "one";
}

/** `of` seen another way. */
export function seen(of: Chart, way: Way): Chart {
  if (way === wayOf(of) && (way !== "two" || of.series.some((s) => s.right))) return of;
  const { index: _, ...rest } = of;
  const series = of.series.map(({ right: _, ...s }) => s);
  if (way === "index") return { ...rest, series, index: true };
  if (way === "one") return { ...rest, series };
  // Parted where one is furthest from the next: the smaller are at the right.
  const all = sizes(of);
  const down = all.toSorted((a, b) => b - a);
  const steps = down.slice(1).map((v, i) => down[i]! / (v || Number.MIN_VALUE));
  const least = down[steps.indexOf(Math.max(...steps))]!;
  return {
    ...rest,
    series: series.map((s, i) => (all[i]! < least ? { ...s, right: true as const } : s)),
  };
}

/** `y` in parts of its first value, which is 100. */
export function indexed(y: (number | null)[]): (number | null)[] {
  const first = y.find((v) => v !== null)!;
  return y.map((v) => (v === null ? null : Number(((v / first) * 100).toPrecision(4))));
}

const YEAR = /^[12]\d{3}$/;
/** Where each of `names` is in time, if they are years or dates one after the
 * other: from 2000 to 2020 is less than from 1950 to 2000. */
export function times(names: string[]): number[] | undefined {
  const at = names.map((name) =>
    YEAR.test(name)
      ? Date.parse(`${name}-01-01`)
      : /^\d{4}-\d\d(-\d\d)?$/.test(name)
        ? Date.parse(name)
        : NaN,
  );
  return at.length > 1 && at.every((v, i) => (i ? v > at[i - 1]! : v === v)) ? at : undefined;
}

/** Whether `next`, of a later answer, is `of` changed: what both have says so,
 * as a small model forgets a name that it is to repeat. */
export function isChanged(of: Chart, next: Chart): boolean {
  if (of.title && of.title === next.title) return true;
  if (of.x.join("\n") !== next.x.join("\n")) return false;
  const values = next.series.map((s) => s.y.join());
  const names = next.series.map((s) => s.name).filter(Boolean);
  return of.series.some((s) => names.includes(s.name) || values.includes(s.y.join()));
}

type Values = Record<string, unknown>;
const isValues = (of: unknown): of is Values =>
  typeof of === "object" && of !== null && !Array.isArray(of);

/** A point as others write it: a pair, or an object of `x` and `y`. */
function pointOf(of: unknown): [string | number, unknown] | undefined {
  const [x, y] = Array.isArray(of) && of.length === 2 ? of : isValues(of) ? [of.x, of.y] : [];
  return (isName(x) || isNumber(x)) && y !== undefined ? [x, y] : undefined;
}

/** `of` as the page is told to be given a chart, if it is as models know it
 * from elsewhere: `x` and `y` are the names of the axes, or each series has
 * points of its own. */
function usual(of: Values): Values {
  const axes = [of.x, of.y].map((a) => (isName(a) ? a : ""));
  const named = axes.some(Boolean) && !of.axes ? { axes } : {};
  const series = isList(of.series) ? of.series : [{ y: isList(of.y) ? of.y : of.data }];
  if (!series.every(isValues)) return of;
  const rows = series.map(({ data, points, ...s }) => ({ ...s, y: s.y ?? data ?? points }));
  if (isList(of.x)) return { ...of, series: rows };
  const drawn = rows.map((s) => (isList(s.y) ? s.y.map(pointOf) : [undefined]));
  const all = drawn.flat();
  if (all.length > MOST_VALUES * MOST_SERIES || !all.every((p) => p !== undefined)) return of;
  const x = [...new Set(all.map((p) => p[0]))];
  if (x.every(isNumber)) x.sort((a, b) => a - b);
  return {
    ...of,
    ...named,
    x,
    series: rows.map((s, i) => {
      const own = new Map(drawn[i] as [string | number, unknown][]);
      return { ...s, y: x.map((at) => own.get(at) ?? null) };
    }),
  };
}

/** The chart that `text` says, or nothing if it is none within the bounds. */
export function chart(text: string): Chart | undefined {
  if (text.length > MOST_CHART) return undefined;
  let of;
  try {
    of = parsed(text);
  } catch {
    return undefined;
  }
  if (!isValues(of)) return undefined;
  of = usual(of);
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
    const { name = "", y, type: as, right, unit, color } = one as Record<string, unknown>;
    if (!isName(name) || !isList(y) || y.length !== x.length) return undefined;
    if (!y.every((v) => v === null || isNumber(v))) return undefined;
    const colour = COLOUR_NAMES.indexOf(String(color));
    const free = colour >= 0 && !read.some((s) => s.colour === colour);
    read.push({
      name,
      y,
      ...(type === "bar" && as === "line" && { line: true }),
      ...(right === true && { right }),
      ...(isName(unit) && unit && { unit }),
      ...(free && { colour }),
    });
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
  // Another scale is for lines, beside something on the first one.
  const lined = (s: Chart["series"][number]) => type === "line" || !!s.line;
  if (stack || !read.every((s) => !s.right || lined(s)) || read.every((s) => s.right))
    for (const s of read) delete s.right;
  const names = x.map(String);
  // Years are names: 1,950 is none.
  const years = numbers && type === "line" && names.every((n) => YEAR.test(n));
  // What is added to a chart is left out if it is wrong: the chart is not.
  const { axes, look } = of;
  const place = isName(look) || isNumber(look) ? names.indexOf(String(look)) : -1;
  const notes = new Map<number, string>();
  if (typeof of.notes === "object" && of.notes !== null)
    for (const [name, note] of Object.entries(of.notes)) {
      const at = names.indexOf(name);
      if (at >= 0 && isName(note) && note.trim()) notes.set(at, note);
    }
  const whole: Chart = {
    ...(Array.isArray(axes) &&
      axes.length === 2 &&
      axes.every(isName) && { axes: [axes[0], axes[1]] as [string, string] }),
    ...(place >= 0 && { look: place }),
    ...(notes.size > 0 && { notes }),
    ...(stack && { stack }),
    type: lines ? "line" : type,
    title,
    unit,
    x: numbers && type !== "bar" && type !== "heat" && !years ? x : names,
    series: read,
  };
  return of.index === true && isIndexed(whole) ? { ...whole, index: true } : whole;
}

/** The numbers that the cells of a column say, or nothing if one is none, or
 * if it cannot be told whether 2.500 is two and a half or as many thousands. */
function numbersOf(cells: string[]): (number | null)[] | undefined {
  const said = cells.map((c) => c.replace(/[*~≈%\s\u202f]/g, ""));
  if (!said.every((c) => /^(?:[-−]?\d[\d.,]*|[-–—]?)$/.test(c))) return undefined;
  const marks = (mark: string) => said.filter((c) => c.includes(mark));
  const [dots, commas] = [marks("."), marks(",")];
  const thousands = (all: string[], mark: string, other: string) =>
    all.some(
      (c) => c.split(mark).length > 2 || (c.includes(other) && c.indexOf(mark) < c.indexOf(other)),
    );
  const decimal = (all: string[], mark: string) =>
    all.some((c) => (c.split(mark).at(-1) ?? "").length !== 3 || /^[-−]?0[.,]/.test(c));
  let point = "";
  if (dots.length && !thousands(dots, ".", ",")) point = ".";
  if (commas.length && !thousands(commas, ",", ".")) {
    if (point) return undefined;
    point = ",";
  }
  if (point && !decimal(marks(point), point)) return undefined;
  const read = said.map((c) => {
    if (!/\d/.test(c)) return null;
    const plain = c.replace("−", "-").replace(point === "," ? /\./g : /,/g, "");
    return Number(point === "." ? plain : plain.replace(/\./g, "").replace(",", "."));
  });
  return read.every((v) => v === null || isNumber(v)) ? read : undefined;
}

/** Fewer rows than this are read as they are. */
const LONG = 10;

/** A long table of figures over time as the chart that shows them, whose
 * table is a press away. */
export function over(rows: string[][]): string | undefined {
  const [head, ...body] = rows;
  if (!head || body.length < LONG || body.length > MOST_VALUES) return undefined;
  if (head.length < 2 || head.length > MOST_SERIES + 1) return undefined;
  const x = body.map((r) => (r[0] ?? "").replace(/[*`]/g, "").trim());
  const at = x.map((v) => /^\d{4}(?:-\d\d){0,2}$/.test(v) && Date.parse(v));
  if (!at.every((v, i) => typeof v === "number" && !(i && v <= Number(at[i - 1]))))
    return undefined;
  const series = [];
  for (const [i, name] of head.entries()) {
    if (!i) continue;
    const y = numbersOf(body.map((r) => r[i] ?? ""));
    if (!y) return undefined;
    series.push({ name: name.replace(/[*`]/g, ""), y });
  }
  const title = series.length === 1 ? series[0]!.name : "";
  const text = JSON.stringify({ type: "line", title, axes: [head[0], ""], x, series });
  return chart(text) && text;
}

/** Whether chart `a` has every value that chart `b` has. */
export function holds(a: string, b: string): boolean {
  const [one, other] = [chart(a), chart(b)];
  if (!one || !other || one.x.map(String).join("\n") !== other.x.map(String).join("\n"))
    return false;
  return other.series.every((s) => one.series.some((o) => o.y.every((v, i) => v === s.y[i])));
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

/** The axes at the left and at the right. If one has its 0 so has the other: a
 * line would seem to grow more than the one beside it. */
export function axes(left: number[], zero: boolean, right: number[], parts: number) {
  const both = [axis(left, zero, parts), axis(right, false, parts)] as const;
  if (!both.some((a) => a.at.includes(0))) return both;
  return [axis(left, true, parts), axis(right, true, parts)] as const;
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
