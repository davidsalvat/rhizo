import { expect, test } from "bun:test";
import { recording } from "../dev/serve.ts";
import type { Said } from "./server.ts";
import { blocks, MOST, Talk, time } from "./talk.ts";

const said = (await recording("conversation"))
  .map(({ event }) => event)
  .flatMap((e) => ("said" in e && e.said.task === 1 ? [e.said] : []));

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
