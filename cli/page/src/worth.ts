import { chart, holds, over } from "./chart.ts";
import { figure } from "./figure.ts";
import type { Block } from "./marks.ts";

/** The items of a figure that has no more than names and texts, which words
 * can say as well. */
function wordy(text: string): { name: string; text: string }[] | undefined {
  const of = figure(text);
  if (!of || of.type === "play" || of.type === "time") return undefined;
  const more = of.items.some(({ name: _, text: __, icon: ___, ...rest }) =>
    Object.values(rest).some((v) => v && String(v)),
  );
  return more ? undefined : of.items;
}

/** What `text` says, without its marks. */
const plain = (text: string) =>
  text
    .replace(/[*_`>"“”«»]/g, "")
    .replace(/\s+/g, " ")
    .trim()
    .toLowerCase();

/** Models write a heading as a line in bold too. */
const isHead = (b: Block | undefined) =>
  b?.kind === "heading" || (b?.kind === "text" && /^\*\*[^*\n]+\*\*:?$/.test(b.text.trim()));

const WORDS = ["text", "list", "quote"];

/** Where a drawing was that is left out. */
const NOTHING: Block = { kind: "text", text: "", source: "" };

/** `all` with each long table of figures over time as a chart, once: what the
 * answer draws of the same values takes its place. The last is left as it is
 * while more of it may come. */
export function charted(all: Block[], going: boolean): Block[] {
  let made = all.map((block, i) => {
    const text =
      block.kind === "table" && !(going && i === all.length - 1) ? over(block.rows) : undefined;
    if (!text) return { block };
    const code = { kind: "code" as const, of: "chart", open: false };
    return { block: { ...code, text, source: text } as Block, text };
  });
  for (const one of made) {
    if (!one.text) continue;
    const text = one.text;
    const again = (b: Block) => b.kind === "code" && b.of === "chart" && !(b.open && going);
    const same = made.find((m) => {
      const b = m.block;
      return m !== one && !m.text && again(b) && b.kind === "code" && holds(b.text, text);
    });
    if (same) one.block = same.block;
    // One that cannot be read was of these too.
    made = made.map((m) => {
      const unread = m.block.kind === "code" && again(m.block) && !chart(m.block.text);
      return m === one || (m !== same && !unread) ? m : { block: NOTHING };
    });
  }
  return made.map((m) => m.block);
}

/** `all` without the drawings that only say again what its words say, or that
 * show a single thing with a text, which is words then. A heading that is
 * left with nothing under it goes too. */
export function worth(all: Block[]): Block[] {
  const words = plain(all.map((b) => (WORDS.includes(b.kind) ? b.source : "")).join("\n"));
  const left: Block[] = [];
  let gone = false;
  // With nothing under it, and the line that parted it from the rest.
  const untitle = () => {
    if (gone && isHead(left.at(-1))) left.pop();
    if (gone && left.at(-1)?.kind === "rule") left.pop();
  };
  for (const block of all) {
    const items = block.kind === "code" && block.of === "figure" ? wordy(block.text) : undefined;
    if (
      block === NOTHING ||
      items?.every((i) => (i.text ? words.includes(plain(i.text)) : items.length === 1))
    ) {
      gone = true;
      continue;
    }
    if (isHead(block) || block.kind === "rule") untitle();
    gone = false;
    if (items?.length === 1) {
      const text = `**${items[0]!.name}**: ${items[0]!.text}`;
      left.push({ kind: "text", text, source: text });
    } else left.push(block);
  }
  untitle();
  return left;
}
