import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import {
  axes,
  axis,
  change,
  chart,
  colours,
  indexed,
  isChanged,
  MOST_CHART,
  MOST_VALUES,
  seen,
  short,
  shown,
  spans,
  standing,
  times,
  wayOf,
} from "./chart.ts";

const bars = {
  type: "bar",
  title: "Time to fork",
  unit: "ms",
  x: ["16 MiB", "128 MiB"],
  series: [
    { name: "Rhizo", y: [147, 728] },
    { name: "Other", y: [7254, null] },
  ],
};
const read = (of: unknown) => chart(JSON.stringify(of));
const y = (n: number, of: unknown = 1) => Array.from({ length: n }, () => of);

test("a chart is read as it was written", () => {
  expect(read(bars)).toEqual(bars as never);
  const line = { type: "line", x: [1, 2.5], series: [{ y: [3, -4] }] };
  expect(read({ ...line, more: "is ignored" })).toEqual({
    ...line,
    title: "",
    unit: "",
    series: [{ name: "", y: [3, -4] }],
  } as never);
  // A year is the name of a bar.
  expect(read({ ...line, type: "bar", x: [2025, 2026] })!.x).toEqual(["2025", "2026"]);
  // Numbers among names are names.
  expect(read({ ...line, x: [1, "b"] })!.x).toEqual(["1", "b"]);
});

test("what is not one within the bounds is none", () => {
  const one = { name: "a", y: [1, 2] };
  for (const other of [
    { type: "pie" },
    { type: ["bar"] },
    { title: 3 },
    { title: "a".repeat(201) },
    { x: [] },
    { x: "ab" },
    { x: ["a"] },
    { x: ["a", null] },
    { series: [] },
    { series: [null, one] },
    { series: [{ name: "a", y: [1] }] },
    { series: [{ name: "a", y: [1, "2"] }] },
    { series: [{ name: "a", y: [1, 1e200] }] },
    { series: [{ name: "a", y: [null, null] }] },
    { series: Array.from({ length: 7 }, () => one) },
    { type: "point", series: Array.from({ length: 4 }, () => one) },
    { x: y(MOST_VALUES + 1), series: [{ y: y(MOST_VALUES + 1) }] },
  ])
    expect([other, read({ ...bars, ...other })]).toEqual([other, undefined]);
  for (const text of ["", "null", "3", "[]", '{"type": "bar"', "type: bar"])
    expect(chart(text)).toBeUndefined();
  const text = JSON.stringify(bars);
  expect(chart(text + " ".repeat(MOST_CHART - text.length))).toBeDefined();
  expect(chart(text + " ".repeat(MOST_CHART - text.length + 1))).toBeUndefined();
  expect(read({ ...bars, x: y(MOST_VALUES), series: [{ y: y(MOST_VALUES) }] })).toBeDefined();
});

test("an axis has round numbers around its values", () => {
  expect(axis([0, 260], true, 3).at).toEqual([0, 100, 200, 300]);
  expect(axis([147, 7254], true)).toEqual({ from: 0, to: 8000, at: [0, 2000, 4000, 6000, 8000] });
  expect(axis([0.1, 0.32], false).at).toEqual([0.1, 0.15, 0.2, 0.25, 0.3, 0.35]);
  expect(axis([-3, 5], true)).toEqual({ from: -4, to: 6, at: [-4, -2, 0, 2, 4, 6] });
  // Bars of 0 have a height to be compared with.
  expect(axis([0, 0], true).at[0]).toBe(0);
});

/** A number of any size, from a seed. */
function some(seed: number): () => number {
  return () => {
    seed = (seed * 48271) % 2147483647;
    return seed / 2147483647;
  };
}

/** Whatever the numbers, an axis ends, holds them, and is finite. */
test("no numbers break an axis", () => {
  const next = some(20261119);
  for (let i = 0; i < 5_000; i++) {
    const values = Array.from({ length: 1 + Math.floor(next() * 4) }, () => {
      const value = (next() - 0.5) * 10 ** (next() * 200 - 100);
      return next() < 0.1 ? 0 : value;
    });
    // Two that only their last digits part.
    if (next() < 0.2) values.push(values[0]! * (1 + Number.EPSILON));
    for (const zero of [true, false]) {
      const { from, to, at } = axis(values, zero);
      expect(from).toBeLessThan(to);
      expect(Math.min(...values)).toBeGreaterThanOrEqual(from);
      expect(Math.max(...values)).toBeLessThanOrEqual(to);
      expect(at.length).toBeWithin(1, 10);
      expect([from, to, ...at].every(Number.isFinite)).toBe(true);
    }
  }
});

test("numbers are short where there is little room", () => {
  expect([shown(0), shown(0.1 + 0.2), shown(-3)]).toEqual(["0", "0.3", "-3"]);
  expect([short(2000, 8000), short(20_000, 20_000)]).toEqual([shown(2000), "20K"]);
  expect(shown(2.28e34)).toBe("2.28E34");
  expect(shown(3e-9)).toBe("3E-9");
});

test("one that cannot be drawn is folded, and one that is coming says so", async () => {
  const { Formatted } = await import("./formatted.tsx");
  const html = (text: string, going = false) =>
    renderToStaticMarkup(Formatted.type({ text, going }));
  const text = `\`\`\`chart\n${JSON.stringify(bars)}`;
  expect(html(`${text}\n\`\`\``)).toContain("<figure");
  expect(html("```chart\n{}\n```")).toMatch(/<details(?! open).*could not read.*<pre/s);
  expect(html(`\`\`\`json\n${JSON.stringify(bars)}\n\`\`\``)).toContain("<figure");
  expect(html('```json\n{"a": 1}\n```')).toContain("<pre");
  // It never ended, but it is all there.
  expect(html(text)).toContain("<figure");
  expect(html(text.slice(0, -5))).toContain("<pre");
  expect(html(text.slice(0, -5), true)).toContain("Drawing a chart");
  expect(html(`${text}\n\`\`\`\nAnd`, true)).toContain("<figure");
});

test("kinds are mixed, stacked and laid out as a map", () => {
  const a = { name: "a", y: [1, 2] };
  const b = { name: "b", y: [3, null] };
  const of = (more: object) => read({ type: "bar", x: ["1", "2"], series: [a, b], ...more })!;
  const mixed = of({ series: [a, { ...b, type: "line" }], stack: true });
  expect([mixed.series.map((s) => s.line), mixed.stack]).toEqual([[undefined, true], undefined]);
  // All lines are a line, and only bars have one over them.
  const lines = of({ series: [{ ...a, type: "line" }] });
  expect([lines.type, lines.series]).toEqual(["line", [a]]);
  expect(of({ type: "line", series: [a, { ...b, type: "line" }] }).series).toEqual([a, b]);
  // Parts of a whole, and what goes below 0 is none.
  expect(spans(of({ stack: true }))[1]).toEqual([[1, 4], undefined]);
  expect(spans(of({ type: "line", stack: true }))[1]).toEqual([
    [1, 4],
    [2, 2],
  ]);
  expect(of({ stack: true, series: [a, { y: [-1, 2] }] }).stack).toBeUndefined();
  const rows = (n: number) => of({ type: "heat", series: Array.from({ length: n }, () => a) });
  expect(rows(31).series).toHaveLength(31);
  expect(rows(32)).toBeUndefined();
});

test("what is added to a chart is read, or left out if it is wrong", () => {
  const added = { axes: ["Size", "Time"], look: "128 MiB", notes: { "16 MiB": "Small", No: "x" } };
  const of = read({ ...bars, ...added })!;
  expect([of.axes, of.look]).toEqual([["Size", "Time"], 1]);
  expect([...of.notes!]).toEqual([[0, "Small"]]);
  for (const wrong of [
    { axes: ["Size"], look: "None", notes: [] },
    { axes: [1, 2], look: {}, notes: { "16 MiB": 3 } },
    { axes: "ab", look: null, notes: null },
  ])
    expect(read({ ...bars, ...wrong })).toEqual(bars as never);
  // A year is looked at by its number.
  const years = { type: "line", x: [2025, 2026], series: [{ y: [1, 2] }], look: 2026 };
  expect(read(years)!.look).toBe(1);
});

test("a value says where it stands, and how it changed", () => {
  const y = [10, 20, null, 20, 5];
  expect([0, 1, 2, 4].map((i) => standing(y, i))).toEqual([
    "number 3 of 4",
    "the highest of 4",
    "",
    "the lowest of 4",
  ]);
  expect(standing([3, 3, 3, 3], 0)).toBe("");
  expect(standing([1, 2, 3], 0)).toBe("");
  expect([0, 1, 2, 3, 4].map((i) => change(y, i))).toEqual([
    "",
    "100 % more than the one before",
    "",
    "",
    "75 % less than the one before",
  ]);
  // There is no part of nothing, nor of a debt.
  expect([change([0, 5], 1), change([-5, 5], 1)]).toEqual(["", ""]);
});

const people = {
  type: "line",
  title: "People",
  x: [1900, 1950, 2000, 2020],
  series: [
    { name: "World", y: [1600, 2500, 6100, 7800] },
    { name: "Spain", y: [18.6, 28, 40.5, 47.4], color: "red" },
  ],
};

test("a line too small for the others has a scale of its own, unless it is told", () => {
  const of = chart(JSON.stringify(people))!;
  expect(of.x).toEqual(["1900", "1950", "2000", "2020"]);
  expect(wayOf(of)).toBe("two");
  expect(seen(of, "two").series.map((s) => !!s.right)).toEqual([false, true]);
  expect(seen(of, "one").series.some((s) => s.right)).toBe(false);
  expect(colours(of)).toEqual([0, 6]);
  const near = {
    ...people,
    series: [people.series[0], { name: "Asia", y: [900, 1400, 3700, 4600] }],
  };
  expect(wayOf(chart(JSON.stringify(near))!)).toBe("one");
  // What was asked for stays, and another scale needs something on the first.
  const [world, spain] = people.series;
  const right = (series: object[]) =>
    chart(JSON.stringify({ ...near, series }))!.series.map((s) => !!s.right);
  expect(right([{ ...world, right: true }, spain!])).toEqual([true, false]);
  expect(right([{ ...world, right: true }])).toEqual([false]);
});

test("each line from 100 tells how much it grew", () => {
  const of = chart(JSON.stringify({ ...people, index: true }))!;
  expect(wayOf(of)).toBe("index");
  expect(indexed(of.series[1]!.y)).toEqual([100, 150.5, 217.7, 254.8]);
  expect(indexed([null, 4, 6])).toEqual([null, 100, 150]);
  const none = {
    ...people,
    index: true,
    series: [{ name: "a", y: [0, 1, 2, 3] }, people.series[0]],
  };
  expect(chart(JSON.stringify(none))!.index).toBeUndefined();
});

test("years and dates are as far apart as they are", () => {
  const [a, b, c] = times(["1950", "2000", "2020"])!;
  expect((c! - b!) / (b! - a!)).toBeCloseTo(0.4, 2);
  expect(times(["2026-01", "2026-02-15"])).toBeDefined();
  for (const none of [["2000", "1990"], ["2000", "2000"], ["a", "b"], ["2000"]])
    expect(times(none)).toBeUndefined();
});

test("a chart is told from one of something else", () => {
  const read = (of: object) => chart(JSON.stringify({ ...people, ...of }))!;
  const first = read({ title: "World", series: [{ name: "n", y: people.series[0]!.y }] });
  expect(isChanged(first, read({}))).toBe(true);
  expect(isChanged(first, read({ title: "World", x: [1, 2, 3, 4] }))).toBe(true);
  expect(isChanged(first, read({ title: "Rain", series: [{ name: "m", y: [1, 2, 3, 4] }] }))).toBe(
    false,
  );
  expect(isChanged(first, read({ title: "Rain", x: [1, 2, 3, 4] }))).toBe(false);
});

test("two axes both have their 0, or none has", () => {
  const starts = (left: number[], right: number[]) =>
    axes(left, false, right, 3).map((a) => a.from);
  expect(starts([1600, 7800], [18.6, 47.4])).toEqual([0, 0]);
  expect(starts([18.6, 47.4], [1600, 7800])).toEqual([0, 0]);
  expect(starts([1000, 1010], [20, 21]).every((from) => from > 0)).toBe(true);
});
