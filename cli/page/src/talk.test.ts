import { expect, test } from "bun:test";
import { recording } from "../dev/serve.ts";
import type { Said } from "./server.ts";
import { blocks, failed, MOST, type Part, Talk, time } from "./talk.ts";

const events = (await recording("conversation")).map(({ event }) => event);
const whole = new Talk();
for (const event of events) {
  if ("said" in event && event.said.task === 1) whole.add(event.said);
  if ("more" in event) whole.grow(event.more);
}
/** What was said, each line as it was at the end, with those that waited. */
const said = events.flatMap((e) =>
  "said" in e && e.said.task === 1 ? [whole.lines().find((l) => l.n === e.said.n) ?? e.said] : [],
);

function part(p: Part): string {
  if ("work" in p)
    return p.work
      .map((w) =>
        "tool" in w
          ? `${w.tool}(${w.args.length}) ${w.result.join()}`
          : "review" in w
            ? `review ${w.review.length}`
            : `thought ${w.thought.length}`,
      )
      .join();
  if ("notice" in p) return `notice ${p.notice}`;
  if ("correction" in p) return `${p.correction} is ${p.right}`;
  if ("written" in p) return `written ${p.written.length}`;
  if ("proposed" in p) return `proposed ${p.proposed.text}`;
  return `${p.text.length}`;
}

/** What the page shows of `lines`, shortened. */
function shown(lines: Said[]): string[] {
  return blocks(lines).map((b) =>
    "line" in b
      ? `${b.line.kind}: ${b.line.text.split("\n")[0]}`
      : `answer: ${b.answer.parts.map(part).join(" | ")}`,
  );
}

test("a conversation is the same in whatever order its lines come", () => {
  const whole = [
    "you: The checkout test fails about one time in five.",
    "answer: write_file(7) wrote 61 bytes | 2",
    "you: And run the test ten times.",
    "answer: 1",
    "unsent: Write it down for the team.",
  ];
  for (const lines of [said, said.toReversed(), [...said, ...said]]) {
    const talk = new Talk();
    for (const line of lines) talk.add(line);
    expect(shown(talk.lines())).toEqual(whole);
    expect(said.every((line) => line.kind !== "waiting" || talk.has(line.n))).toBe(true);
  }
});

test("a line goes on, whatever comes twice", () => {
  const talk = new Talk();
  const line = (text: string): Said => ({ task: 1, n: 5, kind: "text", text });
  const more = (at: number, text: string) => talk.grow({ task: 1, n: 5, at, text });
  more(0, "nobody knows it");
  // Asked for between two pieces: it has the first and half of what follows.
  talk.add(line("One 🌱 two"));
  talk.add(line("One"));
  more(3, " 🌱");
  more(6, " two three");
  more(6, " two three");
  more(99, "a gap");
  expect(talk.lines()).toEqual([line("One 🌱 two three")]);
});

test("thinking pushes out nothing that was said", () => {
  const talk = new Talk();
  talk.add({ task: 1, n: 1, kind: "text", text: "said" });
  for (let n = 2; n <= 1000; n++) talk.add({ task: 1, n, kind: "thought", text: "x".repeat(1000) });
  const kept = talk.lines();
  expect(kept[0]!.text).toBe("said");
  expect(kept.length).toBeLessThan(300);
  expect(talk.cut).toBe(false);
});

test("a message that waits is after the answer it waits for", () => {
  const until = said.findIndex((s) => s.kind === "text") + 1;
  const talk = new Talk();
  for (const line of said.slice(0, until)) talk.add(line);
  expect(shown(talk.lines()).at(-1)).toBe("waiting: And run the test ten times.");
});

test("a cell that prints without end fills no page", () => {
  const talk = new Talk();
  const line = (n: number): Said => ({ task: 1, n, kind: "text", text: "x".repeat(1000) });
  for (let n = 1; n <= 10_000; n++) {
    talk.add(line(n));
    // Twice, as `/task` and the events may give it.
    talk.add(line(n));
  }
  const kept = talk.lines();
  const size = kept.reduce((sum, l) => sum + l.text.length, 0);
  expect(size).toBeLessThan(MOST);
  expect(size).toBeGreaterThan(MOST / 2);
  expect(kept.at(-1)!.n).toBe(10_000);
  expect(kept[0]!.n).toBe(10_001 - kept.length);
  expect(talk.cut).toBe(true);
});

test("an answer is in the order it came", () => {
  const line = (n: number, kind: Said["kind"], at_ms?: number): Said => ({
    task: 1,
    n,
    kind,
    text: "a",
    at_ms,
  });
  const lines = [
    line(1, "thought", 100),
    line(2, "thought"),
    line(3, "text", 400),
    line(4, "tool"),
    line(5, "result"),
    line(6, "tool"),
    line(7, "thought", 500),
    line(8, "turn", 900),
  ];
  const [only] = blocks(lines);
  expect(only).toMatchObject({
    answer: {
      parts: [
        { work: [{ thought: ["a", "a"], from: 100, to: 400 }] },
        { text: ["a"] },
        { work: [{ result: ["a"] }, { result: [] }, { thought: ["a"], from: 500, to: 900 }] },
      ],
      end: { n: 8 },
    },
  });
  expect(shown(lines)).toEqual(["answer: thought 2 | 1 | a(0) a,a(0) ,thought 1"]);
});

test("a review is one, apart from the thoughts about it", () => {
  const kinds: Said["kind"][] = ["tool", "result", "review", "review", "thought", "tool"];
  const lines = kinds.map((kind, i): Said => ({ task: 1, n: i + 1, kind, text: `${i}` }));
  expect(blocks(lines)).toMatchObject([
    {
      answer: {
        parts: [
          { work: [{ tool: "0" }, { review: ["2", "3"] }, { thought: ["4"] }, { tool: "5" }] },
        ],
      },
    },
  ]);
});

test("only what the agent itself says is a notice", () => {
  const line = (n: number, text: string): Said => ({ task: 1, n, kind: "text", text });
  const lines = ["Hello", "[agent] the model failed: cut", "[agent] is a word", "[agent] stopped"];
  expect(shown(lines.map((text, n) => line(n, text)))).toEqual([
    "answer: 1 | notice the model failed: cut | 2",
  ]);
  const failure =
    'HTTP/1.1 502 Bad Gateway: {"error":{"message":"no \\"tokens\\" left","type":"x"}}';
  for (const [raw, words] of [
    [failure, 'no "tokens" left'],
    // The agent shows so much of it and no more.
    [failure.slice(0, 60), 'no "tokens"'],
    ['HTTP/1.1 404 Not Found: {"error":"no such model"}', "no such model"],
    ["HTTP/1.1 500 Internal Server Error: <html>", "Internal Server Error (500)"],
    ["HTTP/1.1 503 Service Unavailable", "Service Unavailable (503)"],
  ] as const) {
    const [only] = blocks([line(1, `[agent] the model failed: ${raw}`)]);
    const notice = `the model's server failed: ${words}`;
    expect(only).toMatchObject({ answer: { parts: [{ notice, raw, failed: true }] } });
  }
});

test("a step that ended in an error has failed", () => {
  const step = (...result: string[]) => ({ tool: "run_js", args: [], result });
  expect(failed(step("error: no file"))).toBe(true);
  expect(failed(step("Traceback (most recent call last):", "  x"))).toBe(true);
  expect(failed(step("no error: 3"))).toBe(false);
  expect(failed(step())).toBe(false);
});

test("what is stopped ends its answer, and the next is another", () => {
  const kinds = ["you", "text", "stopped", "you", "text", "turn"] as const;
  const lines = kinds.map((kind, n) => ({ task: 1, n, kind, text: `${n}` }));
  const all = blocks(lines).map((b) => ("line" in b ? b.line.n : [b.answer.n, b.answer.end?.n]));
  expect(all).toEqual([0, [1, 2], 2, 3, [4, 5]]);
});

test("times are for people", () => {
  expect([1_500, 12_300_000, 3_120_000_000].map(time)).toEqual(["2 µs", "12 ms", "3.1 s"]);
});

test("a correction marks the answer before it, and only that", () => {
  const line = (n: number, kind: Said["kind"], text: string): Said => ({ task: 1, n, kind, text });
  const all = blocks([
    line(1, "text", "It is 3."),
    line(2, "turn", ""),
    line(3, "text", "It is 4."),
    line(4, "turn", ""),
    line(5, "correction", "a -> b -> c"),
    line(6, "text", "It is c."),
    line(7, "turn", ""),
    line(8, "correction", "no sign"),
  ]);
  const answers = all.flatMap((b) => ("answer" in b ? [b.answer] : []));
  expect(answers.map((a) => a.corrected)).toEqual([undefined, 5, 8, undefined]);
  expect(answers[2]!.parts[0]).toEqual({ correction: "a", right: "b -> c", n: 5 });
  expect(answers[3]!.parts[0]).toEqual({ correction: "no sign", right: undefined, n: 8 });
});
