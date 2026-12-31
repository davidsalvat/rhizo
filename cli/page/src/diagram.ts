/** The part of Mermaid's language that the page reads (design D4 of
 * `draw-answers`): flowcharts and sequences, as models write them. */

import { type Named, named } from "./icons.tsx";

export type Shape = "box" | "round" | "circle" | "choice" | "store";
export type Node = { id: string; text: string; shape: Shape; icon?: string };
export type Edge = { from: string; to: string; text: string; dashed: boolean; head: boolean };
/** Nodes, and groups within it, that belong together: the whole is one. An
 * arrow may lead to a group too. */
export type Group = { id: string; title: string; nodes: Node[]; groups: Group[] };
export type Flow = { type: "flow"; across: boolean; whole: Group; edges: Edge[] };

/** Who are lines side by side, and `rows` what happens from the top down. */
export type Row =
  | { kind: "message"; from: number; to: number; text: string; dashed: boolean; head: boolean }
  | { kind: "note"; from: number; to: number; text: string }
  | { kind: "open"; text: string }
  | { kind: "else"; text: string }
  | { kind: "close" };
export type Sequence = {
  type: "sequence";
  who: string[];
  icons: (string | undefined)[];
  rows: Row[];
};

export type Diagram = Flow | Sequence;

export const MOST_DIAGRAM = 16 << 10;
export const MOST_NODES = 60;
export const MOST_EDGES = 120;
const MOST_GROUPS = 12;
const MOST_WHO = 8;
const MOST_TEXT = 200;

/** What is not in the part that is read, and so no diagram. */
class None extends Error {}

/** A text as it is shown: without its quotes, and with its own lines. */
function plain(text: string): string {
  const said = text
    .trim()
    .replace(/^(["'`])([^]*)\1$/, "$2")
    .replace(/<br\s*\/?>|\\n/gi, "\n")
    .replace(/#(quot|amp|lt|gt|(\d{1,6}));/g, (all, name: string, code?: string) => {
      const named = { quot: '"', amp: "&", lt: "<", gt: ">" }[name];
      return named ?? (code && Number(code) <= 0x10ffff ? String.fromCodePoint(Number(code)) : all);
    })
    .trim();
  if (said.length > MOST_TEXT) throw new None();
  return said;
}

/** How a node's text begins and ends, the longest first. */
const SHAPES: [string, string[], Shape][] = [
  ["(((", [")))"], "circle"],
  ["([", ["])"], "round"],
  ["((", ["))"], "circle"],
  ["[[", ["]]"], "box"],
  ["[(", [")]"], "store"],
  ["[/", ["/]", "\\]"], "box"],
  ["[\\", ["\\]", "/]"], "box"],
  ["{{", ["}}"], "box"],
  ["[", ["]"], "box"],
  ["(", [")"], "round"],
  ["{", ["}"], "choice"],
  [">", ["]"], "box"],
];

const ID = /[\p{L}\p{N}_]+(?:[-.](?![-.])[\p{L}\p{N}_]+)*/uy;
/** An arrow whole, with what may follow it between bars, or one with its text
 * within. */
const ARROW =
  /\s*<?(?:(-{2,}|={2,}|-\.+-)(>|[xo](?![\p{L}\p{N}_]))|(-{3,}|={3,}|-\.+-))\s*(?:\|([^|]*)\|)?\s*/uy;
const SPOKEN = /\s*<?(--|==|-\.)\s*([^\s>=.|-][^|]*?)\s*(-{2,}|={2,}|\.+-)([>xo])?\s*/uy;
/** What says how it looks, or what a press does. */
const LOOKS = /^(style|classDef|class|linkStyle|click|direction|accTitle|accDescr)\b/;

function flow(across: boolean, lines: string[]): Flow {
  const nodes = new Map<string, Node>();
  const whole: Group = { id: "", title: "", nodes: [], groups: [] };
  const open = [whole];
  const edges: Edge[] = [];
  const groups = new Set<string>();
  for (const line of lines) {
    if (LOOKS.test(line)) continue;
    if (line === "end") {
      if (open.length === 1) throw new None();
      open.pop();
      continue;
    }
    const sub = /^subgraph\s+(.+)$/.exec(line);
    if (sub) {
      const titled = /^([^\s[]+)\s*\[(.+)\]$/.exec(sub[1]!);
      const [, id, title] = titled ?? ["", sub[1]!.trim(), sub[1]!];
      const group = { id: id!, title: plain(title!), nodes: [], groups: [] };
      if (groups.has(id!)) throw new None();
      // An arrow named it before: it was no node.
      if (nodes.delete(id!)) open[0]!.nodes = open[0]!.nodes.filter((n) => n.id !== id);
      if (groups.add(id!).size > MOST_GROUPS || open.length > 4) throw new None();
      open.at(-1)!.groups.push(group);
      open.push(group);
      continue;
    }
    let at = 0;
    const take = (of: RegExp) => {
      of.lastIndex = at;
      const found = of.exec(line);
      if (found) at = of.lastIndex;
      return found;
    };
    const node = () => {
      const id = take(ID)?.[0];
      if (!id) throw new None();
      if (groups.has(id)) return id;
      let known = nodes.get(id);
      if (!known) {
        if (nodes.size === MOST_NODES) throw new None();
        known = { id, ...named(id), shape: "box" };
        nodes.set(id, known);
        open.at(-1)!.nodes.push(known);
      }
      const shape = SHAPES.find(([begin]) => line.startsWith(begin, at));
      if (shape) {
        const from = at + shape[0].length;
        // Quoted, it may have the ends of a shape within.
        const quoted = /\s*"[^"]*"\s*/y;
        quoted.lastIndex = from;
        const after = quoted.test(line) ? quoted.lastIndex : from;
        const ends = shape[1].map((end) => [line.indexOf(end, after), end.length] as const);
        const [end, long] = ends.filter(([i]) => i >= 0).sort(([a], [b]) => a - b)[0] ?? [];
        if (end === undefined) throw new None();
        Object.assign(known, { icon: undefined }, named(plain(line.slice(from, end)) || id));
        known.shape = shape[2];
        at = end + long!;
      }
      take(/:::[\w-]+/y);
      return id;
    };
    const some = () => {
      const all = [node()];
      while (take(/\s*&\s*/y)) all.push(node());
      return all;
    };
    let from = some();
    while (at < line.length) {
      const arrow = take(ARROW);
      const spoken = arrow ? null : take(SPOKEN);
      if (!arrow && !spoken) throw new None();
      const mark = arrow ? (arrow[1] ?? arrow[3])! : spoken![1]!;
      const text = plain((arrow ? arrow[4] : spoken![2]) ?? "");
      const head = (arrow ? arrow[2] : spoken![4]) !== undefined;
      const to = some();
      for (const a of from)
        for (const b of to)
          edges.push({ from: a, to: b, text, dashed: mark.startsWith("-."), head });
      if (edges.length > MOST_EDGES) throw new None();
      from = to;
    }
  }
  if (nodes.size === 0 || open.length > 1) throw new None();
  return { type: "flow", across, whole, edges };
}

const MESSAGE = /^([^:]+?)\s*(--?)(>>|>|x|X|\))\s*([+-]?)\s*([^:]+?)\s*(?::\s*(.*))?$/;
const NOTE = /^note\s+(over|left of|right of)\s+([^:]+?)\s*:\s*(.*)$/i;

function sequence(lines: string[]): Sequence {
  const who: Named[] = [];
  const names: string[] = [];
  const of = (name: string) => {
    const at = names.indexOf(name);
    if (at >= 0) return at;
    if (!name || names.length === MOST_WHO) throw new None();
    who.push(named(plain(name)));
    return names.push(name) - 1;
  };
  const rows: Row[] = [];
  let open = 0;
  for (const line of lines) {
    if (/^(autonumber|activate|deactivate|title|rect|box|links?|properties)\b/.test(line)) {
      // One whose end is another's would be drawn wrong.
      if (/^(rect|box)\b/.test(line)) throw new None();
      continue;
    }
    const actor = /^(?:create\s+)?(?:participant|actor)\s+(.+?)(?:\s+as\s+(.+))?$/.exec(line);
    const block = /^(loop|alt|opt|par|critical|break|else|and|option)\b\s*(.*)$/.exec(line);
    const note = NOTE.exec(line);
    if (actor) {
      who[of(actor[1]!)] = named(plain(actor[2] ?? actor[1]!));
    } else if (block) {
      const [, kind, text] = block as unknown as [string, string, string];
      const more = ["else", "and", "option"].includes(kind);
      if (more ? open === 0 : ++open > 4) throw new None();
      // In no language but that of the answer.
      const said = plain(kind === "loop" ? `↻ ${text}` : text);
      rows.push({ kind: more ? "else" : "open", text: said });
    } else if (line === "end") {
      if (open-- === 0) throw new None();
      rows.push({ kind: "close" });
    } else if (note) {
      const at = note[2]!.split(",").map((name) => of(name.trim()));
      if (at.length > 2) throw new None();
      rows.push({
        kind: "note",
        from: Math.min(...at),
        to: Math.max(...at),
        text: plain(note[3]!),
      });
    } else {
      const said = MESSAGE.exec(line);
      if (!said) throw new None();
      const [, from, dash, head, , to, text = ""] = said;
      rows.push({
        kind: "message",
        from: of(from!),
        to: of(to!),
        text: plain(text),
        dashed: dash === "--",
        head: head !== ">",
      });
    }
    if (rows.length > MOST_EDGES) throw new None();
  }
  if (open !== 0 || !rows.some((r) => r.kind === "message")) throw new None();
  const icons = who.map((w) => w.icon);
  return { type: "sequence", who: who.map((w) => w.text), icons, rows };
}

/** The statements of `text`: a line may have some, `;` between them. */
function statements(text: string): string[] {
  const lines = text
    .replace(/%%\{[^]*?\}%%/g, "")
    .replace(/^\s*---\n[^]*?\n---\n/, "")
    .split("\n")
    .filter((line) => !/^\s*%%/.test(line));
  return lines.flatMap((line) => line.match(/(?:"[^"]*"|#\w+;|[^;])+/g) ?? []).map((s) => s.trim());
}

/** The diagram that `text` says, or nothing if it is none that is read. */
export function diagram(text: string): Diagram | undefined {
  if (text.length > MOST_DIAGRAM) return undefined;
  const [first = "", ...lines] = statements(text).filter(Boolean);
  try {
    if (first === "sequenceDiagram") return sequence(lines);
    const header = /^(?:flowchart|graph)(?:\s+(TB|TD|BT|LR|RL))?$/.exec(first);
    return header ? flow(/LR|RL/.test(header[1] ?? ""), lines) : undefined;
  } catch (why) {
    if (why instanceof None) return undefined;
    throw why;
  }
}
