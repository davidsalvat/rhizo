/** An answer in slides, as a model writes it: a line before each (design D11 of
 * `draw-answers`). */

import { blocks } from "./marks.ts";
import { DRAWN } from "./tied.ts";

export type Slide = { name: string; text: string };
export type Slides = { before: string; slides: Slide[] };

export const MOST_SLIDES = 8;
const MOST_NAME = 60;

/** The line before a slide, also as those models write it who make a heading
 * of it. */
const MARK =
  /^ {0,3}(?:(?:#{1,6} +)?(?:\*\*)?\[slide\]|(?:#{1,6} +(?:\*\*)?|\*\*)slide *\d*:) *(.*?)(?:\*\*)? *$/i;

/** The lines of `text`, each with the name of the slide that it begins. None
 * begins in code. */
function marked(text: string): { line: string; name?: string }[] {
  if (!/\[slide\]|slide *\d*:/i.test(text)) return [{ line: text }];
  const code = new Set<number>();
  let at = 0;
  const lines = text.split("\n");
  for (const block of blocks(text)) {
    while (!lines[at]!.trim()) at++;
    const long = block.source.split("\n").length;
    if (block.kind === "code") for (let i = at; i < at + long; i++) code.add(i);
    at += long;
  }
  return lines.map((line, i) => ({ line, name: code.has(i) ? undefined : MARK.exec(line)?.[1] }));
}

/** `lines` without the empty ones around them, nor the line that parts them
 * from the next slide. */
const whole = (lines: string[]) =>
  lines
    .join("\n")
    .replace(/^\s*\n/, "")
    .trimEnd()
    .replace(/(?:^|\n\s*\n)-{3,}$/, "");

/** `text` in slides, if it is: two at least, but for one that more follows
 * while it is `going`. */
export function slidesOf(text: string, going: boolean): Slides | undefined {
  const before: string[] = [];
  const slides: { name: string; lines: string[] }[] = [];
  for (const { line, name } of marked(text)) {
    if (name !== undefined) slides.push({ name, lines: [] });
    else (slides.at(-1)?.lines ?? before).push(line);
  }
  const named = slides.every(
    ({ name }, i) =>
      name.length <= MOST_NAME && (name !== "" || (going && i === slides.length - 1)),
  );
  if (!named || slides.length > MOST_SLIDES || slides.length < (going ? 1 : 2)) return undefined;
  return {
    before: whole(before),
    slides: slides.map(({ name, lines }) => ({ name, text: whole(lines) })),
  };
}

/** `text` with headings where its slides would begin. */
export const headed = (text: string): string =>
  marked(text)
    .map(({ line, name }) => (name === undefined ? line : name && `\n### ${name}\n`))
    .join("\n");

/** `text` without what is drawn. */
export const undrawn = (text: string): string =>
  blocks(text)
    .filter((b) => !(b.kind === "code" && DRAWN.includes(b.of)))
    .map((b) => b.source)
    .join("\n\n");
