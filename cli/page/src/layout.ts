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
/** What an icon before a text takes, with the space after it. */
export const [ICON, BEFORE] = [16, 22];
/** Between a box and the next, beside it and below it. */
const GAP = 22;
/** Straight before a turn, so that the head of an arrow is, and between two
 * lines side by side. */
const [STRAIGHT, BESIDE] = [14, 8];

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
  /** `long` is what the longest line of its text takes. */
  nodes: (Box & { node: Node; lines: string[]; long: number })[];
  groups: (Box & { title: string })[];
  /** Each goes through its points in straight lines, along or across, and has
   * its text in a box of its own. One that is `back` goes to a node before. */
  edges: { edge: Edge; points: Point[]; back: boolean; label?: Box & { lines: string[] } }[];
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
/** Where a line may come to a part, from its middle: best at `at`. */
type Reach = { from: number; to: number; at: number };

const clamp = (x: number, from: number, to: number) => Math.min(Math.max(x, from), to);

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
 * last layer. A way is straight where it can be. */
function layered(
  items: Item[],
  links: (Link & { w: number; h: number; turned: boolean; out: Reach; into: Reach })[],
  last: Set<Item>,
  doors: Set<Item>,
) {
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

  /** How far each of `these`, of a layer each, may go to the same place. */
  const room = (these: Item[]) => {
    const all = these.map((i) => {
      const [layer, of] = [best[i.layer]!, apart[i.layer]!];
      const at = layer.indexOf(i);
      const [before, after] = [layer[at - 1], layer[at + 1]];
      return [
        before ? before.at + of[at]! : -Infinity,
        after ? after.at - of[at + 1]! : Infinity,
      ] as const;
    });
    return [Math.max(...all.map((a) => a[0])), Math.min(...all.map((a) => a[1]))] as const;
  };
  const fits = (these: Item[], x: number) => {
    const [from, to] = room(these);
    return x >= from - 0.01 && x <= to + 0.01;
  };
  // What only follows one another is in one line.
  const count = (end: "from" | "to", i: number) =>
    links.filter((l) => l[end] === i && !l.turned).length;
  const follows = (l: (typeof links)[number]) =>
    !l.turned && !l.out.at && !l.into.at && count("from", l.from) === 1 && count("to", l.to) === 1;
  const after = new Map(links.flatMap((l, i) => (follows(l) ? [[l.from, i] as const] : [])));
  const later = new Set([...after.values()].map((i) => links[i]!.to));
  const line = new Map(items.map((i) => [i, [i]]));
  for (const start of after.keys()) {
    if (later.has(start)) continue;
    const these = [items[start]!];
    for (let i = after.get(start); i !== undefined; i = after.get(links[i]!.to))
      these.push(...ways[i]!.slice(1));
    const x = [these.at(-1)!, ...these].map((i) => i.at).find((x) => fits(these, x));
    if (x === undefined) continue;
    these.forEach((i) => (i.at = x));
    these.forEach((i) => line.set(i, these));
  }
  // What one way alone comes to, or leaves, is where that way is.
  const fixed = new Set<Item[]>();
  for (const end of ["to", "from"] as const)
    links.forEach((l, i) => {
      const its = line.get(items[l[end]]!)!;
      const only = doors.has(items[l[end]]!) || (!l.turned && count(end, l[end]) === 1);
      if (!only || (end === "to" ? l.into : l.out).at || fixed.has(its)) return;
      const these = [...new Set([...its, ...ways[i]!.slice(1, -1)])];
      const [from, to] = room(these);
      if (from > to) return;
      const x = clamp(items[l[end]]!.at, from, to);
      these.forEach((i) => (i.at = x));
      fixed.add(its);
    });
  // Then each way turns as little as it can.
  links.forEach(({ out, into }, i) => {
    const way = ways[i]!;
    const steps = way.slice(1, -1);
    const [from, to] = room(steps);
    if (from > to) return;
    const ends = [
      { at: way[0]!.at, reach: out },
      { at: way.at(-1)!.at, reach: into },
    ];
    const turns = (x: number) =>
      ends.filter(({ at, reach }) => x < at + reach.from - 0.01 || x > at + reach.to + 0.01).length;
    const places = [
      ...ends.toReversed().map(({ at, reach }) => at + reach.at),
      ...ends.flatMap(({ at, reach }) => [at + reach.from, at + reach.to]),
      steps[0]!.at,
    ].map((x) => clamp(x, from, to));
    const x = places.reduce((a, b) => (turns(b) < turns(a) ? b : a));
    steps.forEach((s) => (s.at = x));
  });
  return { layers: best, ways };
}

/** What goes aside between two layers, in one line: from its places above to
 * those below. */
type Aside = { above: number[]; below: number[] };

/** Which line each of `asides` has, so that few cross and none is on another. */
function lines(asides: Aside[]): number[] {
  const ends = asides.map(({ above, below }) => {
    const all = [...above, ...below];
    return [Math.min(...all), Math.max(...all)] as const;
  });
  const near = (a: number, b: number) => Math.abs(a - b) < 3;
  // What it costs that `a` is above `b`.
  const cost = asides.map((a, i) =>
    asides.map((b, j) => {
      if (i === j) return 0;
      const within = (x: number, [from, to]: readonly [number, number]) => x > from && x < to;
      const over = a.below.some((x) => b.above.some((y) => near(x, y))) ? 100 : 0;
      return (
        over +
        b.above.filter((x) => within(x, ends[i]!)).length +
        a.below.filter((x) => within(x, ends[j]!)).length
      );
    }),
  );
  let order = asides.map((_, i) => i);
  for (let round = 0; round < 4; round++)
    for (const i of asides.keys()) {
      const others = order.filter((j) => j !== i);
      // Its cost at each place: below those before it, above the others.
      let now = others.reduce((sum, j) => sum + cost[i]![j]!, 0);
      let [least, at] = [now, 0];
      others.forEach((j, k) => {
        now += cost[j]![i]! - cost[i]![j]!;
        if (now < least) [least, at] = [now, k + 1];
      });
      order = others.toSpliced(at, 0, i);
    }
  const line = asides.map(() => 0);
  order.forEach((i, k) => {
    for (const j of order.slice(0, k)) {
      const [a, b] = [ends[i]!, ends[j]!];
      if (a[0] < b[1] + BESIDE && b[0] < a[1] + BESIDE) line[i] = Math.max(line[i]!, line[j]! + 1);
    }
  });
  return line;
}

/** `points` without those that change nothing. */
function plain(points: Point[]): Point[] {
  const same = (a: number, b: number) => Math.abs(a - b) < 0.01;
  return points.reduce<Point[]>((all, p) => {
    const [a, b] = [all.at(-2), all.at(-1)];
    if (b && same(b[0], p[0]) && same(b[1], p[1])) return all;
    if (a && b && [0, 1].some((c) => same(a[c]!, b[c]!) && same(b[c]!, p[c]!))) all.pop();
    all.push(p);
    return all;
  }, []);
}

function move(of: Placed, dx: number, dy: number): Placed {
  const moved = <T extends Box>(box: T): T => ({ ...box, x: box.x + dx, y: box.y + dy });
  const all = (points: Point[]) => points.map(([x, y]): Point => [x + dx, y + dy]);
  return {
    nodes: of.nodes.map(moved),
    groups: of.groups.map(moved),
    edges: of.edges.map(({ edge, points, back, label }) => ({
      edge,
      back,
      points: all(points),
      ...(label && { label: moved(label) }),
    })),
    stubs: new Map([...of.stubs].map(([key, points]) => [key, all(points)])),
  };
}

/** Whether `flow` is one box after another and nothing else: it needs less
 * room than what has ways to tell apart. */
export function isChain({ whole, edges }: Flow): boolean {
  const once = (side: "from" | "to") => new Set(edges.map((e) => e[side])).size === edges.length;
  return (
    !whole.groups.length &&
    whole.nodes.length === edges.length + 1 &&
    edges.every((e) => !e.text && e.from !== e.to) &&
    once("from") &&
    once("to")
  );
}

/** `flow` drawn from left to right if `across`, else from the top down. A
 * chain has longer lines and shorter arrows. */
export function flowAt(flow: Flow, across: boolean, measure: Measure): Drawn {
  const chain = isChain(flow);
  const [most, apart] = chain && !across ? [2 * WIDEST, GAP / 2] : [WIDEST, GAP];
  const size = (node: Node) => {
    const own = flow.edges.filter((e) => e.from === node.id && e.to === node.id);
    const text = [node.text, ...own.map((e) => `↻ ${e.text}`)].join("\n");
    const lines = wrap(text, measure, most);
    const long = widest(lines, measure);
    const [w, h] = [long + (node.icon ? BEFORE : 0) + 2 * PAD, lines.length * LINE + PAD];
    if (node.shape === "circle") return { lines, long, w: Math.max(w, h), h: Math.max(w, h) };
    // The corners of a text are within the sides of its rhomb.
    if (node.shape === "choice") return { lines, long, w: w * 1.5, h: h * 2 };
    return { lines, long, w: Math.max(w, 48), h: node.shape === "store" ? h + 14 : h };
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
      const { lines, long, w, h } = size(node);
      return { of: { ...nothing(), nodes: [{ node, lines, long, x: 0, y: 0, w, h }] }, w, h };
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

    /** An end of a link: at a side of a part of this level, with those that
     * leave or come there as it does; else where a line comes out of a group,
     * or into it, or at the side of all this. */
    type End = { part: number; at?: number; key?: string };
    const endOf = (part: number, id: string, edge: number, out: boolean, how: string): End => {
      const points = parts[part]!.of.stubs.get(stub(edge, out));
      if (points) {
        const { w, h } = parts[part]!;
        const [x, y] = out ? points.at(-1)! : points[0]!;
        return { part, at: across ? y - h / 2 : x - w / 2 };
      }
      return { part, key: `${part} ${out} ${how}` };
    };
    const how = ({ edge, turned }: { edge: Edge; turned: boolean }) => `${turned} ${edge.dashed}`;
    const ends = [
      ...here.map((l) => ({
        from: endOf(l.from, l.first, l.i, true, how(l)),
        to: endOf(l.to, l.last, l.i, false, how(l)),
      })),
      ...ports.map(({ edge, id, out }, i): { from: End; to: End } => {
        const door = { part: many + i, at: 0 };
        const its = endOf(
          within.get(id)!,
          id,
          edge,
          out,
          `port ${flow.edges[edge]!.from === id} ${flow.edges[edge]!.dashed}`,
        );
        return out ? { from: its, to: door } : { from: door, to: its };
      }),
    ];
    const shared = new Map<string, number[]>();
    ends.forEach(({ from, to }, link) => {
      for (const { key } of [from, to])
        if (key) shared.set(key, [...(shared.get(key) ?? []), link]);
    });
    const pointed = (part: number) => {
      const shape = group.nodes[part]?.shape;
      return shape === "choice" || shape === "circle";
    };
    /** How far from the middle of a side a line may be. */
    const half = (part: number) => Math.max(0, items[part]!.w / 2 - 10);
    const reach = ({ part, at, key }: End): Reach => {
      if (at !== undefined) return { from: at, to: at, at };
      const far = shared.get(key!)!.length > 1 || pointed(part) ? 0 : half(part);
      return { from: -far, to: far, at: 0 };
    };
    const links = [
      ...here.map(turn),
      ...ports.map(({ id, out }, i) => {
        const [part, door] = [within.get(id)!, many + i];
        return {
          ...(out ? { from: part, to: door } : { from: door, to: part }),
          w: 0,
          h: 0,
          turned: true,
        };
      }),
    ].map((l, i) => ({ ...l, out: reach(ends[i]!.from), into: reach(ends[i]!.to) }));
    const last = new Set(doors.filter((_, i) => ports[i]!.out));
    const every = [...items, ...doors];
    const { layers, ways } = layered(every, links, last, new Set(doors));

    // Where the lines at each side of a part are.
    const doorsAt = new Map<string, number>();
    for (const part of items.keys())
      for (const out of [true, false]) {
        const its = [...shared]
          .filter(([key]) => key.startsWith(`${part} ${out} `))
          .map(([key, of]) => {
            const next = of.map((link) => ways[link]!.at(out ? 1 : -2)!.at);
            return {
              key,
              next: mean(next),
              wanted: of.length > 1 ? 0 : next[0]! - items[part]!.at,
            };
          })
          .toSorted((a, b) => a.next - b.next);
        const far = half(part);
        const alone = its.length === 1 && pointed(part);
        const wide = Math.min(20, (2 * far) / Math.max(1, its.length - 1));
        const at = spread(
          its.map(({ wanted }) => (alone ? 0 : clamp(wanted, -far, far))),
          its.map((_, i) => (i ? wide : 0)),
        );
        const aside = at.length ? clamp(0, -far - at[0]!, far - at.at(-1)!) : 0;
        its.forEach(({ key }, i) => doorsAt.set(key, items[part]!.at + at[i]! + aside));
      }
    const placeOf = ({ part, at, key }: End) => (key ? doorsAt.get(key)! : every[part]!.at + at!);

    // What goes aside between a layer and the next, those of one side in one.
    const asidesOf = layers.map(() => new Map<string, Aside>());
    const placesOf = ways.map((way, link) => [
      placeOf(ends[link]!.from),
      ...way.slice(1, -1).map((i) => i.at),
      placeOf(ends[link]!.to),
    ]);
    const asideOf = (link: number, step: number) => {
      const { from, to } = ends[link]!;
      const end = step === 0 ? from.key : step === ways[link]!.length - 2 ? to.key : undefined;
      return end ?? `link ${link}`;
    };
    placesOf.forEach((places, link) =>
      places.slice(1).forEach((to, step) => {
        const from = places[step]!;
        const asides = asidesOf[ways[link]![step]!.layer]!;
        const key = asideOf(link, step);
        const its = asides.get(key) ?? { above: [], below: [] };
        its.above.push(from);
        its.below.push(to);
        asides.set(key, its);
      }),
    );
    const turns = asidesOf.map((asides) => {
      const aside = [...asides].filter(([, { above, below }]) =>
        [...above, ...below].some((x) => Math.abs(x - above[0]!) > 0.01),
      );
      const line = lines(aside.map(([, of]) => of));
      return {
        many: Math.max(0, ...line.map((l) => l + 1)),
        line: new Map(aside.map(([key], i) => [key, line[i]!])),
      };
    });

    let down = 0;
    const bands = layers.map((layer, i) => {
      const h = Math.max(0, ...layer.map((i) => i.h));
      const from = down;
      const { many } = turns[i]!;
      const gap = many ? 2 * STRAIGHT + (many - 1) * BESIDE : apart;
      down += h + gap;
      return { from, to: from + h, gap };
    });
    down -= bands.at(-1)!.gap;
    const left = Math.min(...layers.flat().map((i) => i.at - i.w / 2));
    const right = Math.max(...layers.flat().map((i) => i.at + i.w / 2));
    const turned = (x: number, y: number): Point => (across ? [y, x] : [x, y]);
    const middle = (i: Item) => {
      const { from, to } = bands[i.layer]!;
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

    /** Where a line at `x` meets the side of a part: that of a rhomb is not
     * straight. */
    const side = ({ part }: End, x: number, out: boolean) => {
      const { at, w, h, layer } = items[part]!;
      const { from, to } = bands[layer]!;
      const shape = group.nodes[part]?.shape;
      const off = Math.min(1, Math.abs(x - at) / (w / 2));
      const bent = 1 - Math.sqrt(1 - off * off);
      const less =
        shape === "choice"
          ? (off * h) / 2
          : shape === "circle"
            ? (bent * h) / 2
            : shape === "store" && !across
              ? bent * 6
              : 0;
      return (from + to) / 2 + (out ? 1 : -1) * (h / 2 - less);
    };
    const pointsOf = (link: number, edge: number): Point[] => {
      const { from, to } = ends[link]!;
      const [way, places] = [ways[link]!, placesOf[link]!];
      const end = (of: End, x: number, out: boolean): Point[] => {
        if (of.key) return [turned(x - left, side(of, x, out))];
        if (of.part < many) return placed.stubs.get(stub(edge, out))!;
        return [turned(x - left, out ? 0 : down)];
      };
      const steps = places.slice(1).flatMap((x, step): Point[] => {
        const layer = way[step]!.layer;
        const y =
          bands[layer]!.to + STRAIGHT + (turns[layer]!.line.get(asideOf(link, step)) ?? 0) * BESIDE;
        return [turned(places[step]! - left, y), turned(x - left, y)];
      });
      return plain([...end(from, places[0]!, true), ...steps, ...end(to, places.at(-1)!, false)]);
    };
    here.forEach(({ edge, i, lines, w, h, turned }, at) => {
      const points = pointsOf(at, i);
      if (turned) points.reverse();
      const [x, y] = middle(ways[at]![1]!);
      const label = { lines, x: x - w / 2, y: y - h / 2, w, h };
      placed.edges.push({ edge, points, back: turned, ...(lines.length && { label }) });
    });
    ports.forEach(({ edge, out }, i) => {
      placed.stubs.set(stub(edge, out), pointsOf(here.length + i, edge));
    });
    const [w, h] = [right - left, down];
    return { ...placed, ...(across ? { w: h, h: w } : { w, h }) };
  };

  const { nodes, groups, edges, w, h } = lay(flow.whole, []);
  return { nodes, groups, edges, w, h };
}

export type Lines = {
  w: number;
  h: number;
  who: (Box & { lines: string[]; long: number; icon?: string; at: number })[];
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
export function sequenceAt({ who, icons, rows }: Sequence, measure: Measure, most = WIDEST): Lines {
  const heads = who.map((name) => wrap(name, measure, most * 0.75));
  const wide = heads.map((lines, i) =>
    Math.max(widest(lines, measure) + (icons[i] ? BEFORE : 0) + PAD, 44),
  );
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
      long: widest(lines, measure),
      ...(icons[i] && { icon: icons[i] }),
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
