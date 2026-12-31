import { expect, test } from "bun:test";
import { diagram, type Flow, MOST_DIAGRAM, type Sequence } from "./diagram.ts";
import { type Box, flowAt, isChain, type Point, sequenceAt, spread, wrap } from "./layout.ts";

const flow = (text: string) => diagram(`flowchart TD\n${text}`) as Flow | undefined;
const edges = (text: string) =>
  flow(text)?.edges.map(
    (e) => `${e.from}${e.dashed ? "." : "-"}${e.text}${e.head ? ">" : ""}${e.to}`,
  );
const nodes = (text: string) => flow(text)?.whole.nodes.map((n) => [n.id, n.text, n.shape]);

test("nodes are read with their shapes and texts", () => {
  expect(nodes('A[Start] --> B{Is it "good"?}\nB-->C("Yes (it is)")\nC --> D')).toEqual([
    ["A", "Start", "box"],
    ["B", 'Is it "good"?', "choice"],
    ["C", "Yes (it is)", "round"],
    ["D", "D", "box"],
  ]);
  expect(
    nodes('a([x]); b[(y)]; c((z)); d[[w]]; e{{v}}; f[/u/]; g>t]; h["a<br/>b #quot;c#quot;"]')?.map(
      (n) => n.slice(1),
    ),
  ).toEqual([
    ["x", "round"],
    ["y", "store"],
    ["z", "circle"],
    ["w", "box"],
    ["v", "box"],
    ["u", "box"],
    ["t", "box"],
    ['a\nb "c"', "box"],
  ]);
  // Named by its own text once, wherever that is.
  expect(nodes("A --> B\nA[Later]")).toEqual([
    ["A", "Later", "box"],
    ["B", "B", "box"],
  ]);
  expect(nodes("año-2 --> \u4e00")?.map((n) => n[0])).toEqual(["año-2", "\u4e00"]);
});

test("arrows are read as models write them", () => {
  expect(edges("A-->B")).toEqual(["A->B"]);
  expect(edges("A -->|yes| B -- no --> C")).toEqual(["A-yes>B", "B-no>C"]);
  expect(edges("A -.-> B\nA -. may be .-> C\nA ==> D\nA == must ==> E\nA --- F\nA---|t|G")).toEqual(
    ["A.>B", "A.may be>C", "A->D", "A-must>E", "A-F", "A-tG"],
  );
  expect(edges("A & B --> C & D")).toEqual(["A->C", "A->D", "B->C", "B->D"]);
  expect(edges("A[x]:::hot --> B:::cold\nclassDef hot fill:#f00\nstyle A fill:#f00")).toEqual([
    "A->B",
  ]);
  expect(edges('%% said aside\nA --> B; B --> C;\nclick A "https://evil.example"')).toEqual([
    "A->B",
    "B->C",
  ]);
});

test("groups hold their nodes, and arrows lead to them", () => {
  const of = flow("subgraph one [First]\nA --> B\nsubgraph two\nC\nend\nend\nD --> one")!;
  expect(of.whole).toMatchObject({
    nodes: [{ id: "D" }],
    groups: [
      {
        id: "one",
        title: "First",
        nodes: [{ id: "A" }, { id: "B" }],
        groups: [{ title: "two", nodes: [{ id: "C" }] }],
      },
    ],
  });
  expect(of.edges.at(-1)).toMatchObject({ from: "D", to: "one" });
});

test("a sequence is read", () => {
  const of = diagram(`sequenceDiagram
    autonumber
    participant U as The user
    actor S
    U->>S: Ask: now?
    loop Every second
      S-->>+U: Wait
      Note over U,S: Both wait
    end
    alt it works
      S->>S: Note it
    else it fails
      S-xU: Sorry
    end`) as Sequence;
  expect(of.who).toEqual(["The user", "S"]);
  expect(of.rows).toEqual([
    { kind: "message", from: 0, to: 1, text: "Ask: now?", dashed: false, head: true },
    { kind: "open", text: "↻ Every second" },
    { kind: "message", from: 1, to: 0, text: "Wait", dashed: true, head: true },
    { kind: "note", from: 0, to: 1, text: "Both wait" },
    { kind: "close" },
    { kind: "open", text: "it works" },
    { kind: "message", from: 1, to: 1, text: "Note it", dashed: false, head: true },
    { kind: "else", text: "it fails" },
    { kind: "message", from: 1, to: 0, text: "Sorry", dashed: false, head: true },
    { kind: "close" },
  ]);
});

test("what is not in the part that is read is none", () => {
  for (const text of [
    "",
    "pie\ntitle x",
    "gantt",
    "classDiagram\nA <|-- B",
    "flowchart TD",
    "flowchart XX\nA-->B",
    "flowchart TD\nA -->",
    "flowchart TD\n--> B",
    "flowchart TD\nA[never ends --> B",
    "flowchart TD\nA ~~~ B",
    "flowchart TD\nend",
    "flowchart TD\nsubgraph x\nA",
    "flowchart TD\nsubgraph x\nA\nend\nsubgraph x\nB\nend",
    `flowchart TD\nA[${"a".repeat(201)}]`,
    `flowchart TD\n${Array.from({ length: 61 }, (_, i) => `n${i}`).join("\n")}`,
    `flowchart TD\n${"A-->B\n".repeat(121)}`,
    "sequenceDiagram",
    "sequenceDiagram\nA says to B",
    "sequenceDiagram\nloop x\nA->>B: y",
    "sequenceDiagram\nA->>B: y\nend",
    `sequenceDiagram\n${Array.from({ length: 5 }, (_, i) => `a${i}->>b${i}: x`).join("\n")}`,
  ])
    expect([text, diagram(text)]).toEqual([text, undefined]);
  expect(diagram("graph LR\nA-->B".padEnd(MOST_DIAGRAM))).toBeDefined();
  expect(diagram("graph LR\nA-->B".padEnd(MOST_DIAGRAM + 1))).toBeUndefined();
});

const measure = (text: string) => text.length * 7;
const apart = (a: Box, b: Box) =>
  a.x + a.w <= b.x + 0.01 ||
  b.x + b.w <= a.x + 0.01 ||
  a.y + a.h <= b.y + 0.01 ||
  b.y + b.h <= a.y + 0.01;
const inside = (a: Box, w: number, h: number) =>
  a.x > -0.01 && a.y > -0.01 && a.x + a.w < w + 0.01 && a.y + a.h < h + 0.01;

test("whatever the arrows, no two boxes overlap and all is within", () => {
  let seed = 11;
  const next = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
  const shapes = [
    "[a text]",
    "{is it?}",
    "((o))",
    "[(kept)]",
    "(a much longer text for a node)",
    "",
  ];
  let over = 0;
  for (let round = 0; round < 600; round++) {
    const many = 1 + next(12);
    const line = () => {
      const label = next(3) ? "" : "|a label|";
      return `n${next(many)}${shapes[next(6)]} -->${label} n${next(many)}`;
    };
    const lines = Array.from({ length: next(16) + 1 }, line);
    if (next(2)) lines.splice(next(3), 0, "subgraph g1 [A group with a long title]", line(), "end");
    if (next(3) === 0) lines.push("subgraph g2", "x --> y", "end", "g2 --> n0");
    const of = flow(lines.join("\n"))!;
    for (const across of [false, true]) {
      const at = flowAt(of, across, measure);
      const count = new Set(lines.join("\n").match(/\b(n\d+|x|y)\b/g)).size;
      expect(at.nodes.length).toBe(count);
      // A node with an arrow to itself says it in its text.
      const own = of.edges.filter((e) => e.from === e.to).length;
      expect(at.edges.length).toBe(of.edges.length - own);
      const labels = at.edges.flatMap((e) => e.label ?? []);
      at.nodes.forEach((a, i) => {
        expect(inside(a, at.w, at.h)).toBe(true);
        for (const b of at.nodes.slice(i + 1)) expect(apart(a, b)).toBe(true);
        for (const b of labels) expect(apart(a, b)).toBe(true);
      });
      // Nor is an arrow on another, but where both leave or come to one node.
      const pieces = at.edges.flatMap(({ edge, points }) =>
        points.slice(1).map((to, i) => ({ edge, a: points[i]!, b: to })),
      );
      for (const [i, one] of pieces.entries())
        for (const two of pieces.slice(i + 1)) {
          if (one.edge.from === two.edge.from || one.edge.to === two.edge.to) continue;
          for (const c of [0, 1] as const) {
            const flat = [one.a, one.b, two.a, two.b].map((p) => p[c]);
            if (Math.max(...flat) - Math.min(...flat) > 0.5) continue;
            const [p, q, r, s] = [one.a, one.b, two.a, two.b].map((p) => p[1 - c]!);
            const both =
              Math.min(Math.max(p!, q!), Math.max(r!, s!)) -
              Math.max(Math.min(p!, q!), Math.min(r!, s!));
            if (both > 8.01) over += 100;
            else if (both > 1) over += 1;
          }
        }
      // Nor does an arrow go behind a node that is not one of its ends.
      for (const { edge, points } of at.edges) {
        const others = at.nodes.filter((n) => ![edge.from, edge.to].includes(n.node.id));
        for (const [i, to] of points.slice(1).entries()) {
          const [x, y] = points[i]!;
          // It goes along or across, and no other way.
          expect(Math.min(Math.abs(x - to[0]), Math.abs(y - to[1]))).toBeLessThan(0.02);
          const box = {
            x: Math.min(x, to[0]),
            y: Math.min(y, to[1]),
            w: Math.abs(x - to[0]),
            h: Math.abs(y - to[1]),
          };
          for (const n of others) expect(apart(box, n)).toBe(true);
        }
      }
    }
  }
  // Two that change places between two layers may touch for a line's distance:
  // in 4 of these 1,200 drawings.
  expect(over).toBeLessThan(10);
});

test("an arrow goes from its first node to its second, back too", () => {
  const at = flowAt(flow("A --> B\nB --> C\nC --> A")!, false, measure);
  const y = (id: string) => at.nodes.find((n) => n.node.id === id)!;
  expect(y("A").y < y("B").y && y("B").y < y("C").y).toBe(true);
  const back = at.edges[2]!.points;
  expect(back[0]![1]).toBeCloseTo(y("C").y);
  expect(back.at(-1)![1]).toBeCloseTo(y("A").y + y("A").h);
});

test("arrows cross only where they must", () => {
  const drawn = flowAt(
    flow("U --> A --> Q\nQ -->|yes| T\nT -->|what it found| A\nQ -->|no| R")!,
    false,
    measure,
  );
  const cross = (a: Point[], b: Point[]) =>
    a.slice(1).some((to, i) =>
      b.slice(1).some((end, j) => {
        const side = (p: Point, q: Point, r: Point) =>
          Math.sign((q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]));
        const [from, start] = [a[i]!, b[j]!];
        return (
          side(from, to, start) * side(from, to, end) < 0 &&
          side(start, end, from) * side(start, end, to) < 0
        );
      }),
    );
  drawn.edges.forEach((a, i) => {
    for (const b of drawn.edges.slice(i + 1)) expect(cross(a.points, b.points)).toBe(false);
  });
});

test("a sequence goes down, and its texts are within", () => {
  const of = diagram(`sequenceDiagram
    A->>B: A message that is quite long and has more than one line of text
    Note right of B: A note that is rather long as well, and longer than its column
    loop x
      B->>B: To itself
    end`) as Sequence;
  const at = sequenceAt(of, measure);
  const [first, note, own] = at.rows;
  if (first?.kind !== "message" || note?.kind !== "note" || own?.kind !== "message") throw 0;
  expect(first.y < note.box.y && note.box.y + note.box.h < own.y).toBe(true);
  for (const box of [first.text, note.box, own.text, ...at.frames, ...at.who])
    expect(inside(box, at.w, at.h)).toBe(true);
});

test("places are kept apart, as near as can be to those wanted", () => {
  expect(spread([0, 0, 0], [0, 10, 10])).toEqual([-10, 0, 10]);
  expect(spread([0, 50, 40], [0, 10, 10])).toEqual([0, 40, 50]);
  expect(wrap("one two three", measure, 60)).toEqual(["one two", "three"]);
  expect(wrap("a\n\nb", measure)).toEqual(["a", "", "b"]);
});

test("nothing makes the reader throw or go on without end", () => {
  let seed = 5;
  const next = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
  const bits =
    'A|B|n1|[|]|(|)|{|}|"|-->|--|---|-.->|-.|.->|==>|==|&|;|\n|subgraph|end|\\||:|:::|->>|-->>|loop|alt|else|note over|,| |  |<br>|%%|#quot;|é|participant|as|style'
      .split(/(?<!\\)\|/)
      .map((b) => b.replace("\\|", "|"));
  let some = 0;
  for (let i = 0; i < 60_000; i++) {
    const head = ["flowchart TD\n", "graph LR\n", "sequenceDiagram\n"][i % 3]!;
    const of = diagram(
      head + Array.from({ length: next(14) }, () => bits[next(bits.length)]).join(""),
    );
    if (!of) continue;
    some += 1;
    const at = of.type === "flow" ? flowAt(of, of.across, measure) : sequenceAt(of, measure);
    expect(Number.isFinite(at.w) && Number.isFinite(at.h)).toBe(true);
  }
  expect(some).toBeGreaterThan(500);
  // Long, and with much to go back over.
  const long = [`A${"-".repeat(8000)}`, `A[${"(".repeat(8000)}`, `A -- ${"a -".repeat(2500)}`];
  for (const line of [...long, `A -- ${" ".repeat(8000)}`, `a${":a".repeat(4000)}`]) {
    const began = performance.now();
    diagram(`flowchart TD\n${line}`);
    diagram(`sequenceDiagram\n${line}`);
    expect(performance.now() - began).toBeLessThan(2_000);
  }
});

test("a chain is told from what has ways to tell apart, and is lower", () => {
  const chain = flow("A[One] --> B[A name of several words] --> C[Three]")!;
  expect(isChain(chain)).toBe(true);
  for (const other of ["A --> B\nA --> C", "A -->|then| B", "A --> B\nC", "A --> B --> A"])
    expect(isChain(flow(other)!)).toBe(false);
  // The same with a word at an arrow is none, and is higher.
  const told = flow("A[One] -->|a| B[A name of several words] --> C[Three]")!;
  expect(flowAt(chain, false, measure).h).toBeLessThan(flowAt(told, false, measure).h);
});
