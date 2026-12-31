/** Where the parts of a diagram go. Nothing here knows of the page: what a text
 * takes is asked for. */

import type { Edge, Flow, Group, Node, Sequence } from "./diagram.ts";

export type Box = { x: number; y: number; w: number; h: number };
export type Point = [x: number, y: number];
/** How wide a line of text is. */
export type Measure = (text: string) => number;

export const LINE = 18;
const WIDEST = 170;
const PAD = 12;
/** Between a box and the next, beside it and below it. */
const GAP = 22;

/** `text` in lines no wider than `most`, but for a word that is wider alone. */
export function wrap(text: string, measure: Measure, most = WIDEST): string[] {
  return text.split("\n").flatMap((line) => {
    const lines = [""];
    for (const word of line.split(/\s+/).filter(Boolean)) {
      const longer = lines.at(-1) ? `${lines.at(-1)} ${word}` : word;
      if (lines.at(-1) && measure(longer) > most) lines.push(word);
      else lines[lines.length - 1] = longer;
    }
    return lines;
  });
}

const widest = (lines: string[], measure: Measure) => Math.max(...lines.map(measure), 0);

export type Drawn = {
  w: number;
  h: number;
  nodes: (Box & { node: Node; lines: string[] })[];
  groups: (Box & { title: string })[];
  /** Each goes through its points, and has its text in a box of its own. */
  edges: { edge: Edge; points: Point[]; label?: Box & { lines: string[] } }[];
};

type Placed = Omit<Drawn, "w" | "h"> & {
  /** Of the arrows that go out of a group, by `stub`, the part within it. */
  stubs: Map<string, Point[]>;
};
/** The end of an arrow that leads out of a group, down out of it or down into
 * it, whatever way the arrow goes. */
type Port = { edge: number; id: string; out: boolean };
const stub = (edge: number, out: boolean) => `${edge} ${out}`;
const nothing = (): Placed => ({ nodes: [], groups: [], edges: [], stubs: new Map() });

/** What has a place in a layer: a node, a group whole, or an arrow on its way. */
type Item = { w: number; h: number; at: number; layer: number; next: Item[]; before: Item[] };

const item = (w = 0, h = 0): Item => ({ w, h, at: 0, layer: 0, next: [], before: [] });

/** The places nearest to `wanted` that are `apart[i]` at least from the one
 * before. */
export function spread(wanted: number[], apart: number[]): number[] {
  let sum = 0;
  const before = apart.map((a) => (sum += a));
  // Those that would be too near are one block, at their mean.
  const blocks: { mean: number; size: number }[] = [];
  wanted.forEach((at, i) => {
    let block = { mean: at - before[i]!, size: 1 };
    while (blocks.length && blocks.at(-1)!.mean > block.mean) {
      const last = blocks.pop()!;
      const size = last.size + block.size;
      block = { mean: (last.mean * last.size + block.mean * block.size) / size, size };
    }
    blocks.push(block);
  });
  const means = blocks.flatMap(({ mean, size }) => Array.from({ length: size }, () => mean));
  return means.map((mean, i) => mean + before[i]!);
}

const mean = (of: number[]) => of.reduce((a, b) => a + b, 0) / of.length;

/** How often the arrows between two layers cross. */
function crossings(layers: Item[][]): number {
  let count = 0;
  for (const layer of layers) {
    const ends = layer.flatMap((i) => i.next.map((to) => to.at).toSorted((a, b) => a - b));
    ends.forEach((a, i) => (count += ends.slice(i + 1).filter((b) => b < a).length));
  }
  return count;
}

type Link = { from: number; to: number };

/** Which of `links` between `many` parts go back to one before, in the order
 * the parts are met. */
function goBack(many: number, links: Link[]): boolean[] {
  const out = Array.from({ length: many }, () => [] as number[]);
  links.forEach((link) => out[link.from]!.push(link.to));
  const state = out.map(() => 0);
  const back = new Set<string>();
  const visit = (i: number) => {
    state[i] = 1;
    for (const to of out[i]!) {
      if (state[to] === 1) back.add(`${i} ${to}`);
      else if (state[to] === 0) visit(to);
    }
    state[i] = 2;
  };
  const reached = new Set(links.map((l) => l.to));
  const starts = [...out.keys()].filter((i) => !reached.has(i));
  for (const i of [...starts, ...out.keys()]) if (state[i] === 0) visit(i);
  return links.map((l) => back.has(`${l.from} ${l.to}`));
}

/** Gives each of `items` its layer and its place in it, with the way of each of
 * `links`, none of which goes back, from a layer to the next. `last` are in the
 * last layer. */
function layered(items: Item[], links: (Link & { w: number; h: number })[], last: Set<Item>) {
  // Two layers from one to the next: that between them is for the texts.
  for (let more = true; more;) {
    more = false;
    for (const { from, to } of links)
      if (items[to]!.layer < items[from]!.layer + 2)
        [items[to]!.layer, more] = [items[from]!.layer + 2, true];
  }
  // What nothing leads to or from has a few to a layer.
  const linked = new Set(links.flatMap((l) => [l.from, l.to]));
  const end = Math.max(-2, ...[...linked].map((i) => items[i]!.layer));
  items
    .filter((_, i) => !linked.has(i))
    .forEach((alone, i) => (alone.layer = end + 2 + 2 * Math.floor(i / 3)));
  const deepest = Math.max(...items.map((i) => i.layer));
  last.forEach((i) => (i.layer = deepest));

  const layers: Item[][] = [];
  const put = (i: Item) => (layers[i.layer] ??= []).push(i);
  // In the order of the text first.
  items.forEach(put);
  const ways = links.map(({ from, to, w, h }) => {
    const way = [items[from]!];
    const [first, end] = [items[from]!.layer, items[to]!.layer];
    for (let layer = first + 1; layer < end; layer++) {
      const step = layer === first + 1 ? item(w, h) : item();
      step.layer = layer;
      put(step);
      way.push(step);
    }
    way.push(items[to]!);
    way.slice(1).forEach((to, i) => (way[i]!.next.push(to), to.before.push(way[i]!)));
    return way;
  });
  for (let i = 0; i < layers.length; i++) layers[i] ??= [];

  const place = () => layers.forEach((layer) => layer.forEach((i, at) => (i.at = at)));
  place();
  let best = layers.map((l) => [...l]);
  let least = crossings(layers);
  let seed = 1;
  const first = layers.map((l) => [...l]);
  for (let round = 0; round < 96 && least > 0; round++) {
    // Another order to begin with, as some lead to no better one.
    if (round && round % 12 === 0) {
      const by = new Map<Item, number>();
      for (const i of first.flat()) by.set(i, (seed = (seed * 48271) % 2147483647));
      layers.forEach((l, at) => l.splice(0, l.length, ...first[at]!));
      if (round === 12) layers.forEach((l) => l.reverse());
      else layers.forEach((l) => l.sort((a, b) => by.get(a)! - by.get(b)!));
      place();
    }

    const down = round % 2 === 0;
    for (const layer of down ? layers : layers.toReversed()) {
      const by = new Map(
        layer.map((i) => {
          const near = down ? i.before : i.next;
          return [i, near.length ? mean(near.map((n) => n.at)) : i.at];
        }),
      );
      layer.sort((a, b) => by.get(a)! - by.get(b)!).forEach((i, at) => (i.at = at));
    }
    const now = crossings(layers);
    if (now < least) [least, best] = [now, layers.map((l) => [...l])];
  }

  const apart = best.map((layer) =>
    layer.map((i, at) => (at ? (layer[at - 1]!.w + i.w) / 2 + (i.w ? GAP : GAP / 2) : 0)),
  );
  const settle = (layer: number, wanted: (i: Item) => number) => {
    const places = spread(best[layer]!.map(wanted), apart[layer]!);
    best[layer]!.forEach((i, at) => (i.at = places[at]!));
  };
  best.forEach((_, layer) => settle(layer, () => 0));
  for (let round = 0; round < 10; round++) {
    const all = [...best.keys()];
    for (const layer of round % 2 ? all.toReversed() : all)
      settle(layer, (i) => {
        const near = round >= 8 ? [...i.before, ...i.next] : round % 2 ? i.next : i.before;
        return near.length ? mean(near.map((n) => n.at)) : i.at;
      });
  }
  return { layers: best, ways };
}

function move(of: Placed, dx: number, dy: number): Placed {
  const moved = <T extends Box>(box: T): T => ({ ...box, x: box.x + dx, y: box.y + dy });
  const all = (points: Point[]) => points.map(([x, y]): Point => [x + dx, y + dy]);
  return {
    nodes: of.nodes.map(moved),
    groups: of.groups.map(moved),
    edges: of.edges.map(({ edge, points, label }) => ({
      edge,
      points: all(points),
      ...(label && { label: moved(label) }),
    })),
    stubs: new Map([...of.stubs].map(([key, points]) => [key, all(points)])),
  };
}

/** `flow` drawn from left to right if `across`, else from the top down. */
export function flowAt(flow: Flow, across: boolean, measure: Measure): Drawn {
  const size = (node: Node) => {
    const own = flow.edges.filter((e) => e.from === node.id && e.to === node.id);
    const text = [node.text, ...own.map((e) => `↻ ${e.text}`)].join("\n");
    const lines = wrap(text, measure);
    const [w, h] = [widest(lines, measure) + 2 * PAD, lines.length * LINE + PAD];
    if (node.shape === "circle") return { lines, w: Math.max(w, h), h: Math.max(w, h) };
    // The corners of a text are within the sides of its rhomb.
    if (node.shape === "choice") return { lines, w: w * 1.5, h: h * 2 };
    return { lines, w: Math.max(w, 48), h: node.shape === "store" ? h + 14 : h };
  };

  const lay = (group: Group, ports: Port[]): Placed & { w: number; h: number } => {
    // Which part each end is in, if it is here.
    const within = new Map<string, number>();
    group.nodes.forEach((node, i) => within.set(node.id, i));
    const all = (g: Group, i: number) => {
      within.set(g.id, i);
      g.nodes.forEach((node) => within.set(node.id, i));
      g.groups.forEach((g) => all(g, i));
    };
    group.groups.forEach((g, i) => all(g, group.nodes.length + i));
    const many = group.nodes.length + group.groups.length;
    if (!many) return { ...nothing(), w: 0, h: 0 };

    const between = flow.edges.flatMap((edge, i) => {
      const [from, to] = [within.get(edge.from), within.get(edge.to)];
      return from === undefined || to === undefined || from === to ? [] : [{ edge, i, from, to }];
    });
    const back = goBack(many, between);
    // One that goes back is laid the other way round.
    const here = between.map(({ edge, i, from, to }, at) => {
      const lines = edge.text ? wrap(edge.text, measure, 120) : [];
      const size = { w: lines.length ? widest(lines, measure) + 8 : 0, h: lines.length * LINE };
      const laid = back[at]
        ? { from: to, to: from, first: edge.to, last: edge.from }
        : { from, to, first: edge.from, last: edge.to };
      return { edge, i, lines, ...size, ...laid, turned: back[at]! };
    });

    const parts: { of: Placed; w: number; h: number }[] = group.nodes.map((node) => {
      const { lines, w, h } = size(node);
      return { of: { ...nothing(), nodes: [{ node, lines, x: 0, y: 0, w, h }] }, w, h };
    });
    for (const g of group.groups) {
      const its = [
        ...ports,
        ...here.flatMap(({ i, first, last }) => [
          { edge: i, id: first, out: true },
          { edge: i, id: last, out: false },
        ]),
      ].filter(({ id }) => id !== g.id && within.get(id) === parts.length);
      const of = lay(g, its);
      const title = widest([g.title], measure);
      const [w, h] = [Math.max(of.w, title) + 2 * PAD, of.h + 2 * PAD + LINE + 4];
      const placed = move(of, (w - of.w) / 2, PAD + LINE + 4);
      placed.groups.unshift({ title: g.title, x: 0, y: 0, w, h });
      parts.push({ of: placed, w, h });
    }

    // All of it as from the top down: `across`, what is wide is high.
    const turn = <T extends { w: number; h: number }>(of: T) =>
      across ? { ...of, w: of.h, h: of.w } : of;
    const items = parts.map((p) => {
      const { w, h } = turn(p);
      return item(w, h);
    });
    const doors = ports.map(() => item());
    const links = [
      ...here.map(turn),
      ...ports.map(({ id, out }, i) => {
        const [part, door] = [within.get(id)!, many + i];
        return { ...(out ? { from: part, to: door } : { from: door, to: part }), w: 0, h: 0 };
      }),
    ];
    const last = new Set(doors.filter((_, i) => ports[i]!.out));
    const { layers, ways } = layered([...items, ...doors], links, last);
    let down = 0;
    const bands = layers.map((layer) => {
      const h = Math.max(0, ...layer.map((i) => i.h));
      const from = down;
      down += h + GAP;
      return [from, from + h] as const;
    });
    const left = Math.min(...layers.flat().map((i) => i.at - i.w / 2));
    const right = Math.max(...layers.flat().map((i) => i.at + i.w / 2));
    const turned = (x: number, y: number): Point => (across ? [y, x] : [x, y]);
    const middle = (i: Item) => {
      const [from, to] = bands[i.layer]!;
      return turned(i.at - left, (from + to) / 2);
    };
    const placed = nothing();
    parts.forEach((part, i) => {
      const [x, y] = middle(items[i]!);
      const at = move(part.of, x - part.w / 2, y - part.h / 2);
      placed.nodes.push(...at.nodes);
      placed.groups.push(...at.groups);
      placed.edges.push(...at.edges);
      at.stubs.forEach((points, key) => placed.stubs.set(key, points));
    });
    const box = new Map<string, Box>(placed.nodes.map((n) => [n.node.id, n]));
    const known = (g: Group): Group[] => g.groups.flatMap((g) => [g, ...known(g)]);
    // They are in the same order, each before those within it.
    known(group).forEach((g, i) => box.set(g.id, placed.groups[i]!));

    /** The way out of an end, or into it, to where its layer ends. */
    const end = (edge: number, id: string, out: boolean, layer: number): Point[] => {
      const { x, y, w, h } = box.get(id)!;
      const face: Point = across ? [out ? x + w : x, y + h / 2] : [x + w / 2, out ? y + h : y];
      const points = placed.stubs.get(stub(edge, out)) ?? [face];
      const near = (out ? points.at(-1)! : points[0]!)[across ? 1 : 0];
      const edgeOf = turned(near, bands[layer]![out ? 1 : 0]);
      return out ? [...points, edgeOf] : [edgeOf, ...points];
    };
    // Straight through each layer, where no box is in the way.
    const through = (way: Item[]) =>
      way.flatMap((step) => {
        const [from, to] = bands[step.layer]!;
        return from === to ? [] : [turned(step.at - left, from), turned(step.at - left, to)];
      });
    here.forEach(({ edge, i, lines, w, h, first, last, turned }, at) => {
      const way = ways[at]!;
      const points = [
        ...end(i, first, true, way[0]!.layer),
        ...through(way.slice(1, -1)),
        ...end(i, last, false, way.at(-1)!.layer),
      ];
      if (turned) points.reverse();
      const [x, y] = middle(way[1]!);
      const label = { lines, x: x - w / 2, y: y - h / 2, w, h };
      placed.edges.push({ edge, points, ...(lines.length && { label }) });
    });
    ports.forEach(({ edge, id, out }, i) => {
      const way = ways[here.length + i]!;
      const door = way[out ? way.length - 1 : 0]!;
      const points = out
        ? [...end(edge, id, true, way[0]!.layer), ...through(way.slice(1, -1))]
        : [...through(way.slice(1, -1)), ...end(edge, id, false, way.at(-1)!.layer)];
      const own = turned(door.at - left, bands[door.layer]![out ? 0 : 1]);
      const outside = turned(door.at - left, out ? down - GAP : 0);
      placed.stubs.set(
        stub(edge, out),
        out ? [...points, own, outside] : [outside, own, ...points],
      );
    });
    const [w, h] = [right - left, down - GAP];
    return { ...placed, ...(across ? { w: h, h: w } : { w, h }) };
  };

  const { nodes, groups, edges, w, h } = lay(flow.whole, []);
  const c = across ? 1 : 0;
  // The arrows at one side of a node part there, but where it has a corner.
  for (const n of nodes) {
    if (n.node.shape === "choice" || n.node.shape === "circle") continue;
    for (const out of [true, false]) {
      const face = across ? (out ? n.x + n.w : n.x) : out ? n.y + n.h : n.y;
      const ends = edges.flatMap(({ edge, points }) => {
        const ways = [
          ...(edge.from === n.node.id ? [points] : []),
          ...(edge.to === n.node.id ? [points.toReversed()] : []),
        ];
        return ways.filter((way) => Math.abs(way[0]![1 - c]! - face) < 0.01);
      });
      const middle = across ? n.y + n.h / 2 : n.x + n.w / 2;
      const next = (way: Point[]) =>
        way.find((p) => Math.abs(p[c]! - middle) > 0.01)?.[c] ?? middle;
      const apart = Math.min(16, (0.6 * (across ? n.h : n.w)) / ends.length);
      ends
        .toSorted((a, b) => next(a) - next(b))
        .forEach((way, i) => {
          const at = middle + (i - (ends.length - 1) / 2) * apart;
          way[0]![c] = way[1]![c] = at;
        });
    }
  }
  const parted = edges.map((e) => ({
    ...e,
    points: e.points.filter((p, i, all) => {
      const before = all[i - 1];
      return !before || Math.hypot(p[0] - before[0], p[1] - before[1]) > 0.01;
    }),
  }));
  return { nodes, groups, edges: parted, w, h };
}

/** The line through `points`, which leaves and comes straight along the way. */
export function path(points: Point[], across: boolean): string {
  const at = ([x, y]: Point) => `${x.toFixed(1)} ${y.toFixed(1)}`;
  return points.reduce((d, to, i) => {
    if (!i) return `M${at(to)}`;
    const from = points[i - 1]!;
    const half: [Point, Point] = across
      ? [
          [(from[0] + to[0]) / 2, from[1]],
          [(from[0] + to[0]) / 2, to[1]],
        ]
      : [
          [from[0], (from[1] + to[1]) / 2],
          [to[0], (from[1] + to[1]) / 2],
        ];
    return `${d}C${at(half[0])} ${at(half[1])} ${at(to)}`;
  }, "");
}

export type Lines = {
  w: number;
  h: number;
  who: (Box & { lines: string[]; at: number })[];
  rows: (
    | {
        kind: "message";
        from: number;
        to: number;
        y: number;
        dashed: boolean;
        head: boolean;
        text: Box & { lines: string[] };
      }
    | { kind: "note"; box: Box; lines: string[] }
    | { kind: "else"; x: number; y: number; w: number; lines: string[] }
  )[];
  frames: (Box & { lines: string[] })[];
};

/** A sequence with each of its lines in its column and its rows from the top. */
export function sequenceAt({ who, rows }: Sequence, measure: Measure, most = WIDEST): Lines {
  const heads = who.map((name) => wrap(name, measure, most * 0.75));
  const wide = heads.map((lines) => Math.max(widest(lines, measure) + PAD, 44));
  // A text between two neighbours makes their room, up to a width.
  const room = who.map((_, i) => (i ? (wide[i - 1]! + wide[i]!) / 2 + GAP : wide[0]! / 2));
  let after = 0;
  for (const row of rows) {
    if (row.kind !== "message") continue;
    const text = widest(wrap(row.text, measure, most), measure) + 2 * PAD;
    const [a, b] = [Math.min(row.from, row.to), Math.max(row.from, row.to)];
    if (b === a + 1) room[b] = Math.max(room[b]!, text);
    if (a === b && a === who.length - 1) after = Math.max(after, text + 28);
    else if (a === b) room[a + 1] = Math.max(room[a + 1]!, text + 28);
  }
  let [deep, deepest] = [0, 0];
  for (const { kind } of rows) {
    deep += kind === "open" ? 1 : kind === "close" ? -1 : 0;
    deepest = Math.max(deepest, deep);
  }
  const edge = 8 * deepest;
  let x = edge;
  const at = room.map((more) => (x += more));
  const w = at.at(-1)! + Math.max(wide.at(-1)! / 2, after) + edge;
  const top = Math.max(...heads.map((l) => l.length)) * LINE + PAD;
  const drawn: Lines = {
    w,
    h: 0,
    who: heads.map((lines, i) => ({
      lines,
      at: at[i]!,
      x: at[i]! - wide[i]! / 2,
      y: 0,
      w: wide[i]!,
      h: top,
    })),
    rows: [],
    frames: [],
  };
  const open: Lines["frames"] = [];
  let y = top + 14;
  for (const row of rows) {
    if (row.kind === "close") {
      const frame = open.pop()!;
      frame.h = y - frame.y;
      y += 12;
    } else if (row.kind === "open") {
      const inset = 8 * open.length;
      const lines = wrap(row.text, measure, w - 2 * inset - 2 * PAD);
      const frame = { x: inset, y, w: w - 2 * inset, h: 0, lines };
      open.push(frame);
      drawn.frames.push(frame);
      y += lines.length * LINE + 12;
    } else if (row.kind === "else") {
      const { x, w } = open.at(-1)!;
      const lines = wrap(row.text, measure, w - 2 * PAD);
      drawn.rows.push({ kind: "else", x, y, w, lines });
      y += lines.length * LINE + 12;
    } else if (row.kind === "note") {
      const [a, b] = [at[row.from]!, at[row.to]!];
      const lines = wrap(row.text, measure, Math.max(most, b - a));
      const long = Math.max(widest(lines, measure) + 2 * PAD, b - a + 2 * PAD);
      const x = Math.min(Math.max((a + b - long) / 2, edge), Math.max(w - long - edge, edge));
      const box = { x, y, w: long, h: lines.length * LINE + 8 };
      drawn.rows.push({ kind: "note", box, lines });
      drawn.w = Math.max(drawn.w, x + long + edge);
      y += box.h + 14;
    } else {
      const { from, to, dashed, head } = row;
      const own = from === to;
      const [a, b] = [at[Math.min(from, to)]!, at[Math.max(from, to)]!];
      const lines = row.text ? wrap(row.text, measure, own ? most : Math.max(b - a - PAD, 60)) : [];
      const [long, high] = [widest(lines, measure), lines.length * LINE];
      const text = own
        ? { lines, x: a + 28, y, w: long, h: high }
        : { lines, x: (a + b - long) / 2, y, w: long, h: high };
      y += own ? Math.max(high, 20) : high + 4;
      drawn.rows.push({ kind: "message", from: at[from]!, to: at[to]!, y, dashed, head, text });
      y += 18;
    }
  }
  drawn.h = y;
  return drawn;
}
