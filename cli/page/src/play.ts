/** Where a drawing that moves is at each moment (design D9 of `draw-answers`):
 * all of it follows from the time alone, so it can stop, go back and be tested
 * at any moment. */

import type { Edge, Flow } from "./diagram.ts";
import type { Moment } from "./figure.ts";
import type { Point } from "./layout.ts";

/** What moves takes `move` ms, and then waits `hold` to be read. */
export type Stage = { move: number; hold: number };

const between = (least: number, of: number, most: number) => Math.min(most, Math.max(least, of));
const words = (text: string) => text.split(/\s+/).filter(Boolean).length;

/** Slow at both ends: where it goes is seen before it is there. */
export const eased = (part: number) => (part < 0.5 ? 4 * part ** 3 : 1 - (-2 * part + 2) ** 3 / 2);

/** When each stage begins, and the end of the last. */
export function begins(stages: Stage[]): number[] {
  const all = [0];
  for (const { move, hold } of stages) all.push(all.at(-1)! + move + hold);
  return all;
}

/** The stage at `at`, and how much of its movement is done, from 0 to 1. */
export function stageAt(stages: Stage[], at: number): { stage: number; part: number } {
  const all = begins(stages);
  const after = all.findIndex((begin) => begin > at);
  const stage = after < 0 ? stages.length - 1 : after - 1;
  const { move } = stages[stage]!;
  return { stage, part: move ? between(0, (at - all[stage]!) / move, 1) : 1 };
}

/** A line has to be read, so it stays 0.3 s a word and half a second more. */
export const holdOf = (text: string) => between(700, 500 + 300 * words(text), 5000);

/** How long the way along `points` takes: a simple movement is best followed
 * in about a second. */
export function along(points: Point[]): number {
  const long = points.slice(1).reduce((sum, p, i) => sum + far(points[i]!, p), 0);
  return between(450, 300 + long * 3, 1100);
}

const far = (a: Point, b: Point) => Math.hypot(b[0] - a[0], b[1] - a[1]);

/** The point at `part` of the way along `points`. */
export function pointAt(points: Point[], part: number): Point {
  const lengths = points.slice(1).map((p, i) => far(points[i]!, p));
  let left = part * lengths.reduce((a, b) => a + b, 0);
  for (const [i, long] of lengths.entries()) {
    if (left <= long || i === lengths.length - 1) {
      const [[x, y], [to, down]] = [points[i]!, points[i + 1]!];
      const of = long ? Math.min(1, left / long) : 1;
      return [x + (to - x) * of, y + (down - y) * of];
    }
    left -= long;
  }
  return points[0]!;
}

/** The arrows of a flow in the order one follows them: those that leave a
 * node go at once, after one that comes to it. Each goes once. */
export function followed({ whole, edges }: Flow): Edge[][] {
  const into = new Set(edges.filter((e) => e.from !== e.to).map((e) => e.to));
  const within = new Map<string, string[]>();
  const names = (g: Flow["whole"]): string[] => {
    const all = [...g.nodes.map((n) => n.id), ...g.groups.flatMap((g) => [g.id, ...names(g)])];
    within.set(g.id, all);
    return all;
  };
  const left = new Set(edges.filter((e) => e.from !== e.to));
  const seen = new Set<string>();
  const waves: Edge[][] = [];
  const all = names(whole);
  // What comes to a group goes on from what is in it and nothing comes to.
  const inner = (id: string) => (within.get(id) ?? []).filter((one) => !into.has(one));
  const later = new Set([...into].flatMap(inner));
  // First what nothing comes to, in the order it is written.
  const starts = all.filter((id) => !into.has(id) && !later.has(id));
  while (left.size) {
    let here = starts.splice(0).filter((id) => [...left].some((e) => e.from === id));
    if (!here.length) here = [[...left][0]!.from];
    while (here.length) {
      const wave = [...left].filter((e) => here.includes(e.from));
      wave.forEach((e) => left.delete(e));
      if (wave.length) waves.push(wave);
      here.forEach((id) => seen.add(id));
      here = [...new Set(wave.flatMap((e) => [e.to, ...inner(e.to)]))].filter(
        (id) => !seen.has(id),
      );
    }
  }
  return waves;
}

/** How long the reader needs at the end of an arrow. */
export const holdAt = (texts: string[]) => between(350, 150 * words(texts.join(" ")), 1500);

/** A thing of a `play` at one moment: where it is, and how much of it is seen.
 * `x` counts places and `y` rows. */
export type Tile = {
  key: string;
  name: string;
  icon?: string;
  x: number;
  y: number;
  seen: number;
  on: boolean;
};

type Place = { x: number; y: number; of: Moment["rows"][number]["has"][number]; on: boolean };

/** What is where in `moment`. The second of a name is another thing. */
function places(moment: Moment): Map<string, Place> {
  const all = new Map<string, Place>();
  const many = new Map<string, number>();
  moment.rows.forEach((row, y) =>
    row.has.forEach((of, x) => {
      const nth = (many.get(of.name) ?? 0) + 1;
      many.set(of.name, nth);
      all.set(`${of.name} ${nth}`, { x, y, of, on: moment.on.includes(of.name) });
    }),
  );
  return all;
}

/** The things on the way from the moment before `stage` to that one. */
export function tilesAt(moments: Moment[], stage: number, part: number): Tile[] {
  const to = places(moments[stage]!);
  const from = stage ? places(moments[stage - 1]!) : to;
  const done = eased(part);
  return [...new Set([...from.keys(), ...to.keys()])].sort().flatMap((key) => {
    const [a, b] = [from.get(key), to.get(key)];
    const { of, on } = (b ?? a)!;
    const [first, last] = [a ?? b!, b ?? a!];
    const seen = a && b ? 1 : b ? part : 1 - part;
    if (!seen) return [];
    // Two that change places do not hide each other: one goes over the other.
    const over = first.y === last.y && last.x < first.x ? 0.42 * Math.sin(Math.PI * done) : 0;
    return {
      key,
      ...of,
      x: first.x + (last.x - first.x) * done,
      y: first.y + (last.y - first.y) * done - over,
      seen,
      on: on && Boolean(b),
    };
  });
}
