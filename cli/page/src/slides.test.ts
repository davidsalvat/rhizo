import { expect, test } from "bun:test";
import { headed, slidesOf, undrawn } from "./slides.ts";

const DRAWING = "```mermaid\nflowchart LR\nA --> B\n```";

test("slides are read as models write them", () => {
  const text = `It stays here.\n\n[slide] It comes in\n${DRAWING}\nThe agent reads it.\n\n### [slide] It decides\n**[slide] It ends**\nDone.`;
  expect(slidesOf(text, false)).toEqual({
    before: "It stays here.",
    slides: [
      { name: "It comes in", text: `${DRAWING}\nThe agent reads it.` },
      { name: "It decides", text: "" },
      { name: "It ends", text: "Done." },
    ],
  });
});

test("one slide alone, too many or without a name are headings", () => {
  const many = (n: number) => Array.from({ length: n }, (_, i) => `[slide] S${i}\ntext`).join("\n");
  expect(slidesOf(many(8), false)?.slides).toHaveLength(8);
  for (const text of [
    many(1),
    many(9),
    "[slide]\na\n[slide] b",
    `[slide] ${"x".repeat(61)}\n[slide] b`,
  ])
    expect(slidesOf(text, false)).toBeUndefined();
  expect(headed("a\n[slide] One\nb")).toBe("a\n\n### One\n\nb");
  // While it is written the first is a slide, and the last may have no name yet.
  expect(slidesOf(many(1), true)?.slides).toHaveLength(1);
  expect(slidesOf("[slide] a\n[slide]", true)?.slides).toHaveLength(2);
});

test("what is in code or in a line is no slide", () => {
  const code = "```\n[slide] a\n[slide] b\n```";
  expect(slidesOf(code, false)).toBeUndefined();
  expect(headed(code)).toBe(code);
  expect(slidesOf("Write [slide] a\nand [slide] b", false)).toBeUndefined();
  expect(slidesOf(`[slide] a\n\n\n${code}\n\n[slide] b`, false)?.slides).toHaveLength(2);
});

test("the text alone has no drawing, and code stays", () => {
  expect(undrawn(`One\n${DRAWING}\n\`\`\`sh\nls\n\`\`\`\nTwo`)).toBe(
    "One\n\n```sh\nls\n```\n\nTwo",
  );
});

test("no line is lost, whatever the text is", () => {
  let seed = 3;
  const next = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
  const lines = [
    "[slide] A",
    "[slide] B c",
    "",
    "word",
    "```",
    "~~~",
    "- item",
    "  more",
    "> q",
    "$$",
    "x $$",
    "| a | b |",
    "|---|---|",
    "# H",
  ];
  for (let i = 0; i < 3000; i++) {
    const text = Array.from({ length: next(16) }, () => lines[next(lines.length)]).join("\n");
    const of = slidesOf(text, next(2) === 1);
    const said = (all: string) =>
      all
        .split("\n")
        .filter((l) => l.trim())
        .join("\n");
    if (!of) {
      expect(said(headed(text)).replaceAll("### ", "[slide] ")).toBe(said(text));
      continue;
    }
    const back = [of.before, ...of.slides.map((s) => `[slide] ${s.name}\n${s.text}`)].join("\n");
    expect(said(back).trim()).toBe(said(text).trim());
  }
});

test("a slide that is marked as a heading is one", () => {
  const two =
    "Son cuerdas.\n\n---\n\n**Slide: Conceptos**\n\na\n\n---\n\n### Slide 2: Historia\n\nb";
  expect(slidesOf(two, false)).toEqual({
    before: "Son cuerdas.",
    slides: [
      { name: "Conceptos", text: "a" },
      { name: "Historia", text: "b" },
    ],
  });
  // One alone is a heading, without the word.
  expect(headed("**Slide: Conceptos**\n\na")).toContain("### Conceptos\n");
  // Within a sentence it is no mark.
  expect(slidesOf("Slide: a\n\nb\n\nSlide: c", false)).toBeUndefined();
});
