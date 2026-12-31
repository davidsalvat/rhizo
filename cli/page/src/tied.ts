/** The names of what an answer draws, and where its words say them (design D11
 * of `draw-answers`). */

import { chart } from "./chart.ts";
import { diagram, type Group } from "./diagram.ts";
import { figure } from "./figure.ts";

/** The blocks that are drawn. */
export const DRAWN = ["chart", "figure", "mermaid"];

/** What is shorter is in other words by chance, and what is longer is no name. */
const LEAST = 3;
const MOST = 40;

/** What a name and the words that say it have in common. */
export const tieOf = (name: string): string =>
  name.replace(/[`*]/g, "").replace(/\s+/g, " ").trim().toLowerCase();

const nodes = (group: Group): string[] => [
  ...group.nodes.map((n) => n.text),
  ...group.groups.flatMap(nodes),
];

function names(of: string, text: string): string[] {
  if (of === "chart") {
    const series = chart(text)?.series ?? [];
    return series.length > 1 ? series.map((s) => s.name) : [];
  }
  if (of === "mermaid") {
    const drawn = diagram(text);
    if (!drawn) return [];
    return drawn.type === "flow" ? nodes(drawn.whole) : drawn.who;
  }
  const drawn = figure(text);
  if (!drawn) return [];
  if (drawn.type === "play")
    return drawn.items.flatMap((m) => m.rows.flatMap((r) => r.has.map((h) => h.name)));
  if (drawn.type === "parts")
    return drawn.items.flatMap((i) => [i.name, ...i.items.map((one) => one.name)]);
  return drawn.items.map((i) => i.name);
}

/** What finds the names of `drawings` in a text, if they have any. */
export function tiesOf(drawings: { of: string; text: string }[]): RegExp | undefined {
  const all = new Set(
    drawings
      .flatMap(({ of, text }) => names(of, text))
      .map(tieOf)
      .filter((n) => n.length >= LEAST && n.length <= MOST && /\p{L}/u.test(n)),
  );
  if (!all.size) return undefined;
  // Of two names that begin alike the longer is meant.
  const any = [...all]
    .sort((a, b) => b.length - a.length)
    .map((n) => n.replace(/[\\^$.*+?()[\]{}|/]/g, "\\$&").replaceAll(" ", "\\s+"));
  return new RegExp(`(?<![\\p{L}\\p{N}_])(?:${any.join("|")})(?![\\p{L}\\p{N}_])`, "giu");
}

/** `text` in parts, those at odd places the names in it, each the first time. */
export function tied(text: string, ties: RegExp): string[] {
  const parts: string[] = [];
  const had = new Set<string>();
  let from = 0;
  for (const { 0: name, index } of text.matchAll(ties)) {
    if (had.has(tieOf(name))) continue;
    had.add(tieOf(name));
    parts.push(text.slice(from, index), name);
    from = index + name.length;
  }
  return [...parts, text.slice(from)];
}
