import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { axis, chart, MOST_CHART, MOST_VALUES, short, shown } from "./chart.ts";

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

test("one that cannot be drawn is code, and one that is coming says so", async () => {
  const { Formatted } = await import("./formatted.tsx");
  const html = (text: string, going = false) =>
    renderToStaticMarkup(Formatted.type({ text, going }));
  const text = `\`\`\`chart\n${JSON.stringify(bars)}`;
  expect(html(`${text}\n\`\`\``)).toContain("<figure>");
  expect(html("```chart\n{}\n```")).toContain("<pre");
  expect(html(`\`\`\`json\n${JSON.stringify(bars)}\n\`\`\``)).toContain("<pre");
  // It never ended, but it is all there.
  expect(html(text)).toContain("<figure>");
  expect(html(text.slice(0, -5))).toContain("<pre");
  expect(html(text.slice(0, -5), true)).toContain("Drawing a chart");
  expect(html(`${text}\n\`\`\`\nAnd`, true)).toContain("<figure>");
});
