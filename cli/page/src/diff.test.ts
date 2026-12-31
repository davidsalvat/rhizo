import { expect, test } from "bun:test";
import { compare, parts } from "./diff.ts";

const told = (before: string, after: string) =>
  compare(before, after).map(({ was, is, same }) =>
    same ? `  ${was!.n} ${is!.n} ${is!.text}` : `${was?.text ?? ""}|${is?.text ?? ""}`,
  );

test("lines that changed are beside each other", () => {
  expect(told("a\nb\nc\nd\n", "a\nB\nc\nd\ne\n")).toEqual([
    "  1 1 a",
    "b|B",
    "  3 3 c",
    "  4 4 d",
    "|e",
  ]);
  expect(told("a\nb\nc\nd", "b\nx\nd")).toEqual(["a|", "  2 1 b", "c|x", "  4 3 d"]);
  expect(told("", "a\n")).toEqual(["|a"]);
  expect(told("a\n", "")).toEqual(["a|"]);
  expect(told("a\n", "a\n")).toEqual(["  1 1 a"]);
  // An empty line is one.
  expect(told("a\n\n", "a\n")).toEqual(["  1 1 a", "|"]);
});

test("each side is whole, whatever changed", () => {
  // Every text of up to five lines of two kinds, against every other.
  const texts = [""];
  for (const text of texts) if (text.length < 10) texts.push(`${text}a\n`, `${text}b\n`);
  for (const before of texts)
    for (const after of texts) {
      const rows = compare(before, after);
      const side = (of: "was" | "is") =>
        rows.flatMap((r) => (r[of] ? [`${r[of].text}\n`] : [])).join("");
      expect([side("was"), side("is")]).toEqual([before, after]);
      const numbers = rows.flatMap((r) => (r.is ? [r.is.n] : []));
      expect(numbers).toEqual(numbers.map((_, i) => i + 1));
    }
});

test("two large texts with nothing alike are soon compared", () => {
  const text = (of: string) => Array.from({ length: 100_000 }, (_, i) => `${of}${i}\n`).join("");
  const rows = compare(`first\n${text("a")}last\n`, `first\n${text("b")}last\n`);
  expect(rows.length).toBe(100_002);
  expect(rows.filter((r) => r.same).length).toBe(2);
});

test("what is far from every change is apart", () => {
  const before = Array.from({ length: 20 }, (_, i) => `${i}\n`);
  const after = before.with(10, "x\n");
  const all = parts(compare(before.join(""), after.join("")));
  expect(all.map((p) => [p.apart, p.rows.length])).toEqual([
    [true, 7],
    [false, 7],
    [true, 6],
  ]);
});
