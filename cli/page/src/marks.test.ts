import { expect, test } from "bun:test";
import { beginning, outcome } from "./marks.ts";

const LONG = "More of it. ".repeat(30).trim();

test("the outcome is a short first paragraph with much after it", () => {
  expect(outcome(`Done.\nAll ten pass.\n \n${LONG}\n\n- one`, false)).toEqual([
    "Done.\nAll ten pass.",
    `${LONG}\n\n- one`,
  ]);
  expect(outcome(`${"a".repeat(400)}\n\n${LONG}`, false)).toBeDefined();
});

test("slides come after the outcome, and are not cut", () => {
  const slides = `[slide] How\n${LONG}\n\n**[slide] Why**\n${LONG}`;
  for (const between of ["\n", "\n\n"])
    expect(outcome(`Done.${between}${slides}`, false)).toEqual(["Done.", slides]);
  expect(outcome(slides, false)).toBeUndefined();
  expect(outcome(slides, true)).toBeUndefined();
});

test("an answer without that form is whole", () => {
  for (const text of [
    "",
    LONG,
    `${LONG}\n${LONG}`,
    `${"a".repeat(401)}\n\n${LONG}`,
    `# Title\n\n${LONG}`,
    `- one\n- two\n\n${LONG}`,
    `It is:\n\`\`\`\na\n\n${LONG}\n\`\`\``,
    `| a | b |\n|---|---|\n| 1 | 2 |\n\n${LONG}`,
    "Done.\n\nThat is all.",
    `Done.\n\n${"a".repeat(200)}`,
  ])
    expect(outcome(text, false)).toBeUndefined();
});

test("what is still written may yet be long", () => {
  expect(outcome("Done.\n\nThat", true)).toEqual(["Done.", "That"]);
  expect(outcome("Done.\n\n", true)).toBeUndefined();
  expect(outcome("Done.", true)).toBeUndefined();
});

test("a short answer is its own beginning", () => {
  expect(beginning("Done.\nAll pass.")).toBe("Done.\nAll pass.");
  expect(beginning("Done.\n\nMore")).toBe("Done.");
  for (const none of ["", "# Title", "```\ncode\n```", "a".repeat(401)])
    expect(beginning(none)).toBeUndefined();
});
