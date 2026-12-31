/** What a figure of an answer shows, as a model writes it in a block (design
 * D5 of `draw-answers`). */

import { named } from "./icons.tsx";
import { parsed } from "./json.ts";

export type Item = { name: string; text: string; icon?: string };
/** What is where at one moment of a `play`, and what to look at. */
export type Moment = {
  text: string;
  rows: { name: string; has: { name: string; icon?: string }[] }[];
  on: string[];
};
export type Figure = { title: string } & (
  | { type: "steps"; items: (Item & { result: string })[] }
  | { type: "guide"; items: (Item & { run: string; check: string })[] }
  | { type: "options"; items: (Item & { good: string[]; bad: string[]; best: boolean })[] }
  | { type: "change"; items: (Item & { before: string; after: string })[] }
  | { type: "time"; items: (Item & { from: number; to: number; when: string })[] }
  | { type: "parts"; items: (Item & { items: Item[] })[] }
  | { type: "play"; items: Moment[] }
);

export const MOST_FIGURE = 16 << 10;
const MOST_ITEMS = 12;
const MOST_OPTIONS = 6;
const MOST_PARTS = 24;
const MOST_NAME = 60;
const MOST_TEXT = 200;
/** What says more of an item: a paragraph, which the page can show. */
const MOST_WORDS = 1000;
const MOST_MOMENTS = 24;
const MOST_ROWS = 6;
/** What moves is short, as many are side by side. */
const MOST_TILE = 24;
/** What is to be written in a step of a guide. */
const MOST_RUN = 1000;

type Values = Record<string, unknown>;

/** What is not within the bounds, and so no figure. */
class None extends Error {}

function text(of: unknown, most = MOST_TEXT): string {
  if (of === undefined || of === null) return "";
  if (typeof of !== "string" && typeof of !== "number" && typeof of !== "boolean") throw new None();
  const said = String(of).trim();
  if (said.length > most) throw new None();
  return said;
}

/** One text alone is a list of one. */
function list(of: unknown, most: number): unknown[] {
  const all = of === undefined || of === null ? [] : Array.isArray(of) ? of : [of];
  if (all.length > most) throw new None();
  return all;
}

/** An item, of which a name alone may be written. */
function item(of: unknown): { values: Values; said: Item } {
  const values = (typeof of === "object" && of !== null ? of : { name: of }) as Values;
  const { text: name, icon } = named(text(values.name));
  const its = icon ? { icon } : {};
  if (!name || name.length > MOST_NAME) throw new None();
  return { values, said: { name, text: text(values.text, MOST_WORDS), ...its } };
}

const DATE = /^(\d{4})(-\d\d)?(-\d\d)?([T ]\d\d:\d\d)?(:\d\d)?Z?$/;

/** A moment: a number, or a date in milliseconds. */
function moment(of: unknown): { at: number; date: boolean } {
  if (typeof of === "number" && Math.abs(of) <= 1e15) return { at: of, date: false };
  const parts = DATE.exec(text(of));
  if (!parts || (parts[4] && !parts[3]) || (parts[5] && !parts[4])) throw new None();
  const [, year, month = "-01", day = "-01", hour = "T00:00", second = ":00"] = parts;
  const at = Date.parse(`${year}${month}${day}${hour.replace(" ", "T")}${second}Z`);
  if (Number.isNaN(at)) throw new None();
  return { at, date: true };
}

/** The rows of a moment: an object of lists, or one list without a name. */
function momentOf(of: unknown): Moment {
  if (typeof of !== "object" || of === null) throw new None();
  const v = of as Values;
  const tile = (one: unknown) => {
    const { text: name, icon } = named(text(one, MOST_TILE + 20));
    if (!name || name.length > MOST_TILE) throw new None();
    return { name, ...(icon && { icon }) };
  };
  const rows = Array.isArray(v.rows)
    ? [["", v.rows] as const]
    : typeof v.rows === "object" && v.rows !== null
      ? Object.entries(v.rows)
      : [];
  if (!rows.length || rows.length > MOST_ROWS) throw new None();
  return {
    text: text(v.text ?? v.name),
    rows: rows.map(([name, has]) => ({
      name: text(name, MOST_NAME),
      has: list(has, MOST_ITEMS).map(tile),
    })),
    on: list(v.on, MOST_ITEMS).map((one) => tile(one).name),
  };
}

/** All moments have the rows of all, in the order they come. */
function play(items: unknown): Moment[] {
  const all = list(items, MOST_MOMENTS).map(momentOf);
  const names = [...new Set(all.flatMap((m) => m.rows.map((r) => r.name)))];
  if (all.length < 2 || names.length > MOST_ROWS) throw new None();
  return all.map((m) => ({
    ...m,
    rows: names.map((name) => m.rows.find((r) => r.name === name) ?? { name, has: [] }),
  }));
}

function read({ type, title, items }: Values): Figure {
  if (type === "play") return { title: text(title), type, items: play(items) };
  const all = list(items, type === "options" ? MOST_OPTIONS : MOST_ITEMS).map(item);
  if (all.length === 0) throw new None();
  const named = { title: text(title) };
  switch (type) {
    case "steps":
      return {
        ...named,
        type,
        items: all.map(({ values: v, said }) => ({ ...said, result: text(v.result) })),
      };
    case "guide":
      return {
        ...named,
        type,
        items: all.map(({ values: v, said }) => ({
          ...said,
          run: text(v.run, MOST_RUN),
          check: text(v.check),
        })),
      };
    case "options": {
      const why = (of: unknown) => list(of, MOST_ITEMS).map((one) => text(one));
      return {
        ...named,
        type,
        items: all.map(({ values: v, said }) => ({
          ...said,
          good: why(v.good),
          bad: why(v.bad),
          best: v.best === true,
        })),
      };
    }
    case "change":
      return {
        ...named,
        type,
        items: all.map(({ values: v, said }) => {
          const [before, after] = [text(v.before), text(v.after)];
          if (!before && !after) throw new None();
          return { ...said, before, after };
        }),
      };
    case "time": {
      const spans = all.map(({ values: v, said }) => {
        const from = moment(v.from);
        const to = v.to === undefined || v.to === null ? from : moment(v.to);
        if (to.at < from.at || to.date !== from.date) throw new None();
        const ends = to.at === from.at ? [v.from] : [v.from, v.to];
        return { ...said, from: from.at, to: to.at, date: from.date, when: ends.join(" – ") };
      });
      if (spans.some((s) => s.date !== spans[0]!.date)) throw new None();
      return { ...named, type, items: spans.map(({ date: _, ...span }) => span) };
    }
    case "parts": {
      const parts = all.map(({ values: v, said }) => ({
        ...said,
        items: list(v.items, MOST_ITEMS).map((one) => item(one).said),
      }));
      if (parts.reduce((n, p) => n + 1 + p.items.length, 0) > MOST_PARTS) throw new None();
      return { ...named, type, items: parts };
    }
    default:
      throw new None();
  }
}

/** `text` with the backslashes of its formulas doubled: models write `\sqrt` and
 * `\frac` in a text of JSON as they do elsewhere. */
function slashed(text: string): string {
  const good = /\\(\\|["/n]|u[\da-fA-F]{4}|[bfrt](?![a-z]))|\\/g;
  return text.replace(good, (all, rest) => (rest ? all : "\\\\"));
}

/** The figure that `text` says, or nothing if it is none within the bounds. */
export function figure(text: string): Figure | undefined {
  if (text.length > MOST_FIGURE) return undefined;
  try {
    const of: unknown = parsed(slashed(text));
    return typeof of === "object" && of !== null ? read(of as Values) : undefined;
  } catch (why) {
    if (why instanceof None || why instanceof SyntaxError) return undefined;
    throw why;
  }
}

/** Where each span begins and how long it is, in hundredths of the whole. */
export function spans(items: { from: number; to: number }[]): { at: number; long: number }[] {
  const first = Math.min(...items.map((i) => i.from));
  const whole = Math.max(...items.map((i) => i.to)) - first || 1;
  return items.map((i) => ({
    at: ((i.from - first) / whole) * 100,
    long: ((i.to - i.from) / whole) * 100,
  }));
}
