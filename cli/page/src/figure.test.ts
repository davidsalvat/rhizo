import { expect, test } from "bun:test";
import { figure, MOST_FIGURE, spans } from "./figure.ts";

const read = (of: unknown) => figure(JSON.stringify(of));

test("each figure is read as it was written", () => {
  const item = { name: "One", text: "What it is" };
  const all = [
    { type: "steps", items: [{ ...item, result: "4" }] },
    { type: "guide", items: [{ ...item, run: "cd a\nls", check: "It says b" }] },
    { type: "options", items: [{ ...item, good: ["fast"], bad: ["large"], best: true }] },
    { type: "change", items: [{ ...item, before: "3 s", after: "1 s" }] },
    { type: "parts", items: [{ ...item, items: [item] }] },
  ];
  for (const of of all) expect(read({ title: "A", ...of })).toEqual({ title: "A", ...of } as never);
});

test("a figure is read as small models write it", () => {
  // Names alone, one reason alone, numbers, and keys of others.
  expect(read({ type: "steps", items: ["Look", { name: "Do", result: 4, icon: "x" }] })).toEqual({
    type: "steps",
    title: "",
    items: [
      { name: "Look", text: "", result: "" },
      { name: "Do", text: "", result: "4" },
    ],
  });
  expect(read({ type: "options", items: [{ name: "A", good: "fast", best: "yes" }] })).toEqual({
    type: "options",
    title: "",
    items: [{ name: "A", text: "", good: ["fast"], bad: [], best: false }],
  });
  expect(read({ type: "change", items: [{ name: "A", before: 0, after: null }] })!.items).toEqual([
    { name: "A", text: "", before: "0", after: "" },
  ]);
});

test("a formula is read with one backslash or two", () => {
  const result = (written: string) =>
    figure(`{"type": "steps", "items": [{"name": "a", "result": "${written}"}]}`)!.items[0];
  const written = String.raw`$\sqrt{2} \times \frac12 \approx \beta$`;
  for (const as of [written, written.replaceAll("\\", "\\\\")])
    expect(result(as)).toHaveProperty("result", written);
  expect(result(String.raw`say \"a\" \u00f3 \\`)).toHaveProperty("result", 'say "a" ó \\');
});

test("times are of one kind and in order", () => {
  const time = (...items: object[]) => read({ type: "time", items });
  const day = Date.UTC(2026, 11, 31);
  expect(
    time({ name: "a", from: "2026-12-31", to: "2027" }, { name: "b", from: "2026-12-31 10:30" })!
      .items,
  ).toEqual([
    { name: "a", text: "", from: day, to: day + 864e5, when: "2026-12-31 – 2027" },
    { name: "b", text: "", from: day + 378e5, to: day + 378e5, when: "2026-12-31 10:30" },
  ] as never);
  expect(time({ name: "a", from: 1969 })).toBeDefined();
  for (const [from, to] of [
    ["2026-12-31", "2026-12-30"],
    ["2026-13-01", null],
    ["10:30", null],
    ["2026 10:30", null],
    ["soon", null],
    [1, "2026"],
    [null, 3],
    [1e300, null],
  ])
    expect([from, time({ name: "a", from, to })]).toEqual([from, undefined]);
  expect(time({ name: "a", from: 1 }, { name: "b", from: "2026-01" })).toBeUndefined();
  expect(
    spans([
      { from: 10, to: 20 },
      { from: 15, to: 15 },
      { from: 20, to: 30 },
    ]),
  ).toEqual([
    { at: 0, long: 50 },
    { at: 25, long: 0 },
    { at: 50, long: 50 },
  ]);
  expect(spans([{ from: 3, to: 3 }])).toEqual([{ at: 0, long: 0 }]);
});

test("what is no figure within the bounds is none", () => {
  const many = (n: number) => Array.from({ length: n }, () => "a");
  for (const [type, items] of [
    ["steps", []],
    ["steps", undefined],
    ["steps", many(13)],
    ["steps", [{ text: "no name" }]],
    ["steps", [null]],
    ["steps", ["a".repeat(61)]],
    ["steps", [{ name: "a", text: "a".repeat(1001) }]],
    ["steps", [{ name: "a", result: "a".repeat(201) }]],
    ["steps", [{ name: "a", result: { of: 1 } }]],
    ["guide", [{ name: "a", run: "a".repeat(1001) }]],
    ["guide", [{ name: "a", run: ["ls"] }]],
    ["options", many(7)],
    ["options", [{ name: "a", good: [["b"]] }]],
    ["change", ["a"]],
    ["time", ["a"]],
    [
      "parts",
      [
        { name: "a", items: many(12) },
        { name: "b", items: many(11) },
      ],
    ],
    ["pie", ["a"]],
    [["steps"], ["a"]],
  ] as const)
    expect([type, items, read({ type, items })]).toEqual([type, items, undefined] as never);
  for (const text of ["", "null", "3", "[]", '{"type": "steps"', "steps"])
    expect(figure(text)).toBeUndefined();
  const text = JSON.stringify({ type: "steps", items: ["a"] });
  expect(figure(text.padEnd(MOST_FIGURE))).toBeDefined();
  expect(figure(text.padEnd(MOST_FIGURE + 1))).toBeUndefined();
});

test("any JSON is a figure within the bounds or none", () => {
  let seed = 7;
  const next = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
  const pick = <T>(of: T[]) => of[next(of.length)]!;
  const keys = "name text result run check good bad best before after from to items title".split(
    " ",
  );
  const value = (deep: number): unknown =>
    pick<() => unknown>([
      () => pick(["a", "", "2026-02-30", "2026-02-03", "b".repeat(61), "c".repeat(201)]),
      () => pick([0, -1, 1e16, 2026]),
      () => pick([null, true, undefined]),
      () => (deep ? Array.from({ length: next(14) }, () => value(deep - 1)) : "x"),
      () => (deep ? Object.fromEntries(keys.map((k) => [k, value(deep - 1)])) : "y"),
    ])();
  let some = 0;
  for (let i = 0; i < 20_000; i++) {
    const type = pick(["steps", "options", "change", "time", "parts"]);
    const items = Array.from({ length: 1 + next(3) }, () => ({ name: "a", from: 1, before: "b" }));
    const key = pick(keys);
    for (const item of items) if (next(2)) Object.assign(item, { [key]: value(2) });
    const of = read({ type, items });
    if (!of) continue;
    some += 1;
    expect(of.items.length).toBeGreaterThan(0);
    if (of.type === "play") {
      for (const { rows } of of.items) expect(rows.length).toBe(of.items[0]!.rows.length);
      continue;
    }
    for (const one of of.items) expect(one.name.length).toBeWithin(1, 61);
    if (of.type === "time")
      for (const { at, long } of spans(of.items)) {
        expect(at).toBeWithin(0, 100.001);
        expect(at + long).toBeLessThanOrEqual(100.001);
      }
  }
  expect(some).toBeGreaterThan(5_000);
});
