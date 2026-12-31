import { expect, test } from "bun:test";
import { recording } from "../dev/serve.ts";
import type { Said } from "./server.ts";
import { blocks, MOST, Talk, time } from "./talk.ts";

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

/** What the page shows of `lines`, shortened. */
function shown(lines: Said[]): string[] {
  return blocks(lines).map((b) =>
    "line" in b
      ? `${b.line.kind}: ${b.line.text.split("\n")[0]}`
      : `answer: ${b.answer.steps.map((s) => `${s.tool}(${s.args.length}) ${s.result.join()}`).join()} | ${b.answer.text.length}`,
  );
}

test("a conversation is the same in whatever order its lines come", () => {
  const whole = [
    "you: The checkout test fails about one time in five.",
    "answer: write_file(7) wrote 61 bytes | 2",
    "you: And run the test ten times.",
    "answer:  | 1",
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

test("times are for people", () => {
  expect([1_500, 12_300_000, 3_120_000_000].map(time)).toEqual(["2 µs", "12 ms", "3.1 s"]);
});
