import { expect, test } from "bun:test";
import { diagram, type Flow } from "./diagram.ts";
import { figure } from "./figure.ts";
import { begins, eased, followed, holdOf, pointAt, stageAt, tilesAt } from "./play.ts";

const flow = (text: string) => diagram(`flowchart TD\n${text}`) as Flow;
const waves = (text: string) =>
  followed(flow(text)).map((wave) => wave.map((e) => `${e.from}${e.to}`).join(" "));
const play = (items: unknown) => {
  const of = figure(JSON.stringify({ type: "play", items }));
  return of?.type === "play" ? of.items : undefined;
};

test("arrows are followed from where nothing comes, each once", () => {
  for (const [text, order] of [
    ["A --> B\nB --> C", ["AB", "BC"]],
    ["B --> C\nA --> B", ["AB", "BC"]],
    ["U --> A\nA --> Q\nQ --> T\nT --> A\nQ --> R", ["UA", "AQ", "QT QR", "TA"]],
    // Nothing begins it.
    ["A --> B\nB --> A", ["AB", "BA"]],
    // Two apart, and an arrow to itself, which is a text.
    ["A --> B\nC --> D\nD --> D", ["AB CD"]],
    // What comes to a group goes on from what is in it.
    ["A --> g\nsubgraph g\nB --> C\nend\nC --> D", ["Ag", "BC", "CD"]],
  ] as const)
    expect([text, waves(text)]).toEqual([text, [...order]]);
});

test("whatever the flow, each arrow is followed once", () => {
  let seed = 5;
  const next = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
  for (let round = 0; round < 500; round++) {
    const many = 1 + next(9);
    const line = () => `n${next(many)} --> n${next(many)}`;
    const lines = Array.from({ length: 1 + next(14) }, line);
    if (next(2)) lines.push("subgraph g", line(), "end", `g --> n${next(many)}`);
    const of = flow(lines.join("\n"));
    const all = followed(of).flat();
    expect(new Set(all).size).toBe(all.length);
    expect(all.length).toBe(of.edges.filter((e) => e.from !== e.to).length);
  }
});

test("the stage and its movement follow from the time", () => {
  const stages = [
    { move: 0, hold: 100 },
    { move: 200, hold: 100 },
  ];
  expect(begins(stages)).toEqual([0, 100, 400]);
  for (const [at, stage, part] of [
    [0, 0, 1],
    [99, 0, 1],
    [100, 1, 0],
    [200, 1, 0.5],
    [300, 1, 1],
    [400, 1, 1],
  ] as const)
    expect([at, stageAt(stages, at)]).toEqual([at, { stage, part }]);
  expect([0, 0.5, 1].map(eased)).toEqual([0, 0.5, 1]);
  expect(holdOf("one two three four five")).toBe(2000);
});

test("a point goes along a line with corners", () => {
  const line: [number, number][] = [
    [0, 0],
    [10, 0],
    [10, 30],
  ];
  for (const [part, at] of [
    [0, [0, 0]],
    [0.125, [5, 0]],
    [0.25, [10, 0]],
    [0.5, [10, 10]],
    [1, [10, 30]],
  ] as const)
    expect(pointAt(line, part)).toEqual([...at]);
  expect(
    pointAt(
      [
        [3, 4],
        [3, 4],
      ],
      0.5,
    ),
  ).toEqual([3, 4]);
});

test("things go from place to place, and none is lost on the way", () => {
  const moments = play([
    { text: "A list", rows: { List: [5, 3], Done: [] }, on: [5, 3] },
    { text: "They change places", rows: { List: [3, 5] } },
    { text: "3 is done and 7 comes", rows: { List: [5, 7], Done: ["3"] }, on: 3 },
  ])!;
  const at = (stage: number, part: number) =>
    tilesAt(moments, stage, part).map((t) => [
      t.name,
      t.x,
      Number(t.y.toFixed(2)) + 0,
      t.seen,
      t.on,
    ]);
  expect(at(0, 1)).toEqual([
    ["3", 1, 0, 1, true],
    ["5", 0, 0, 1, true],
  ]);
  // In the middle one is over the other.
  expect(at(1, 0.5)).toEqual([
    ["3", 0.5, -0.42, 1, false],
    ["5", 0.5, 0, 1, false],
  ]);
  expect(at(2, 0.5)).toEqual([
    ["3", 0, 0.5, 1, true],
    ["5", 0.5, -0.42, 1, false],
    ["7", 1, 0, 0.5, false],
  ]);
  expect(at(2, 1)).toEqual([
    ["3", 0, 1, 1, true],
    ["5", 0, 0, 1, false],
    ["7", 1, 0, 1, false],
  ]);
});

test("two of one name are two things", () => {
  const moments = play([{ rows: ["a", "a"] }, { rows: ["a"] }])!;
  expect(tilesAt(moments, 0, 1).map((t) => t.x)).toEqual([0, 1]);
  expect(tilesAt(moments, 1, 0.5).map((t) => [t.x, t.seen])).toEqual([
    [0, 1],
    [1, 0.5],
  ]);
});

test("a play is within its bounds or none", () => {
  const one = { text: "x", rows: { List: ["a"] } };
  expect(play([one, one])).toBeDefined();
  expect(play([{ rows: { A: ["a"] } }, { rows: { B: ["a"] } }])!.map((m) => m.rows)).toEqual([
    [
      { name: "A", has: [{ name: "a" }] },
      { name: "B", has: [] },
    ],
    [
      { name: "A", has: [] },
      { name: "B", has: [{ name: "a" }] },
    ],
  ]);
  for (const wrong of [
    [one],
    [one, {}],
    [one, null],
    [one, { rows: { List: ["a".repeat(25)] } }],
    [one, { rows: { List: Array(13).fill("a") } }],
    [one, { rows: { List: [{}] } }],
    [one, { rows: Object.fromEntries("abcdefg".split("").map((k) => [k, []])) }],
    Array(25).fill(one),
  ])
    expect([wrong, play(wrong)]).toEqual([wrong, undefined]);
});
