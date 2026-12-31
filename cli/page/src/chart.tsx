import { memo, type MouseEvent, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  axes,
  axis,
  change,
  type Chart,
  chart,
  colours,
  indexed,
  isIndexed,
  isParted,
  seen,
  short,
  shown,
  spans,
  standing,
  times,
  type Way,
  wayOf,
} from "./chart.ts";
import { named, picture, save, table } from "./saved.ts";
import { tieOf } from "./tied.ts";
import { useVersions } from "./versions.tsx";

/** Of each series by its place, never by its value: `page.css` has them. */
const COLOURS = [
  ["bg-chart-1", "fill-chart-1", "stroke-chart-1"],
  ["bg-chart-2", "fill-chart-2", "stroke-chart-2"],
  ["bg-chart-3", "fill-chart-3", "stroke-chart-3"],
  ["bg-chart-4", "fill-chart-4", "stroke-chart-4"],
  ["bg-chart-5", "fill-chart-5", "stroke-chart-5"],
  ["bg-chart-6", "fill-chart-6", "stroke-chart-6"],
  ["bg-chart-7", "fill-chart-7", "stroke-chart-7"],
] as const;

/** Height of a chart that does not grow with its rows. */
const HEIGHT = 160;
const BAR = 22;
const LETTER = 6.8;

/** About how wide `text` is on an axis. */
const wide = (text: string) =>
  [...text].reduce((all, c) => all + (c.codePointAt(0)! < 0x1100 ? LETTER : 13), 0);
const cut = (text: string, room: number) => {
  if (wide(text) <= room) return text;
  let short = text;
  while (short && wide(`${short}…`) > room) short = [...short].slice(0, -1).join("");
  return `${short}…`;
};

/** A bar from the 0 at `zero` to `end`, `thick` from `at`, round at its end. */
function bar(across: boolean, at: number, thick: number, zero: number, end: number): string {
  const long = Math.abs(end - zero);
  const round = Math.min(4, long, thick / 2);
  const back = end > zero ? -round : round;
  const to = (along: number, side: number) => (across ? `${along} ${side}` : `${side} ${along}`);
  return (
    `M${to(zero, at)}L${to(end + back, at)}Q${to(end, at)} ${to(end, at + Math.min(round, thick / 2))}` +
    `L${to(end, at + thick - round)}Q${to(end, at + thick)} ${to(end + back, at + thick)}L${to(zero, at + thick)}Z`
  );
}

/** A series' line, in pieces where it has no value. */
function line(xs: number[], ys: (number | undefined)[]): string {
  return ys
    .map((y, i) => (y === undefined ? "" : `${ys[i - 1] === undefined ? "M" : "L"}${xs[i]} ${y}`))
    .join("");
}

const namesAtEnds = (of: Chart) =>
  of.type === "line" && of.series.length > 1 && of.series.every((s) => s.name);
/** Whether there is room for a line of text at each of `ys`. */
const apart = (ys: (number | undefined)[]) =>
  ys.every((y, i) => y !== undefined && ys.every((o, j) => i === j || Math.abs(o! - y) >= 15));

/** What is drawn. A press on a place `opens` it, and again closes it. */
function Plot({
  of,
  width,
  open,
  opens,
  legend,
}: {
  of: Chart;
  width: number;
  /** Told whether the series need a legend. */
  legend: (needed: boolean) => void;
  open?: number;
  opens: (place?: number) => void;
}) {
  const [pointed, setPointed] = useState<number>();
  const names = of.x.map((x) => (typeof x === "number" ? shown(x) : x));
  const paint = colours(of);
  const ends = of.index
    ? of.series.map((s) =>
        indexed(s.y).map((v): [number, number] | undefined => (v === null ? undefined : [0, v])),
      )
    : spans(of);
  const valuesOf = (right: boolean) =>
    ends.flatMap((s, i) =>
      !!of.series[i]!.right === right ? s.flatMap((v) => (v ? [v[1]] : [])) : [],
    );
  const values = valuesOf(false);
  const bars = of.type === "bar";
  // The series that have a scale of their own, at the right.
  const others = valuesOf(true);
  const [scale, second] = others.length
    ? axes(values, bars || !!of.stack, others, 3)
    : [axis(values, bars || !!of.stack, 3)];
  const most = Math.max(Math.abs(scale.from), Math.abs(scale.to));
  const marks = scale.at.map((v) => short(v, most));
  const side = Math.max(...marks.map(wide)) + 10;
  const seconds = second?.at.map((v) =>
    short(v, Math.max(Math.abs(second.from), Math.abs(second.to))),
  );
  const count = names.length;
  const all = of.series.length;
  /** How many bars there are beside each other, and which each series is. */
  const slots = of.series.map((o, s) => {
    if (o.line || !bars) return -1;
    return of.stack ? 0 : of.series.slice(0, s).filter((o) => !o.line).length;
  });
  const many = bars ? Math.max(...slots) + 1 : all;
  const over = of.series.some((s) => s.line);

  // Each bar has its value at its end when there are few.
  const said = bars && all === 1 && count <= 12 && scale.from >= 0;
  // Such bars lie down, a line of text each, but for what follows in time. So
  // do those whose names have no room below them.
  const each = (width - side - 8) / count;
  const inTime = names.every((name) => /^\D{0,4}\d/.test(name));
  const down =
    bars &&
    !over &&
    ((said && !inTime) || Math.max(...names.map(wide)) > each - 6 || each < many * 6 + 6);
  // What is said at each bar needs no axis.
  const plain = said;
  const nameRoom = down
    ? Math.min(Math.max(...names.map(wide)), width * 0.35) + (of.notes ? 18 : 10)
    : side;
  const thickness = down ? (plain ? 14 : Math.min(BAR, Math.max(8, 26 - 4 * many))) : 0;
  const row = down ? many * (thickness + 2) + 10 : 0;
  // Of many, the highest has it, and the one that the answer is about.
  const only = all === 1 && of.type !== "point" ? of.series[0]!.y : [];
  const highest = only.indexOf(Math.max(...only.filter((v) => v !== null)));
  const tags = only.map((v, i) =>
    v !== null && (said || i === of.look || (i === highest && of.look === undefined && v > 0))
      ? shown(v)
      : "",
  );
  const tagRoom = tags.length ? Math.max(...tags.map(wide)) + 8 : 0;

  const box = down
    ? { left: nameRoom, right: width - Math.max(tagRoom, 12), top: 4, bottom: 4 + row * count }
    : {
        left: plain ? 0 : side,
        right: width - 8 - (seconds ? Math.max(...seconds.map(wide)) + 6 : 0),
        top: tags.length ? 20 : 8,
        bottom: HEIGHT - 24,
      };
  const height = !down ? HEIGHT : box.bottom + (plain ? 4 : 22);
  // Without an axis the longest bar has all the room.
  const to = plain ? Math.max(...values) || 1 : scale.to;
  const part = (v: number) => (v - scale.from) / (to - scale.from);
  const along = (v: number) =>
    down
      ? box.left + part(v) * (box.right - box.left)
      : box.bottom - part(v) * (box.bottom - box.top);

  /** Where value `v` of series `s` is. */
  const up = (v: number, s: number) =>
    second && of.series[s]!.right
      ? box.bottom - ((v - second.from) / (second.to - second.from)) * (box.bottom - box.top)
      : along(v);

  // Lines are named where they end, if there they are apart.
  const lasts = ends.map((s) => {
    const last = s.at(-1);
    return last && along(of.stack ? (last[0] + last[1]) / 2 : last[1]);
  });
  const named = namesAtEnds(of) && !second && width > 480 && apart(lasts);
  if (named) box.right -= Math.max(...of.series.map((s) => wide(cut(s.name, 120)))) + 4;
  useLayoutEffect(() => legend(!named), [legend, named]);

  /** Where each x is, across the chart. */
  const numbers = typeof of.x[0] === "number" ? (of.x as number[]) : undefined;
  const across = numbers && axis(numbers, false);
  const time = of.type === "line" && !numbers ? times(names) : undefined;
  const inner = box.right - box.left - 12;
  const slot = down ? row : (box.right - box.left) / count;
  const at = (i: number) => {
    if (down) return box.top + (i + 0.5) * slot;
    if (bars) return box.left + (i + 0.5) * slot;
    if (across)
      return box.left + 6 + ((numbers![i]! - across.from) / (across.to - across.from)) * inner;
    if (time) return box.left + 6 + ((time[i]! - time[0]!) / (time.at(-1)! - time[0]!)) * inner;
    return box.left + 6 + (count === 1 ? inner / 2 : (i / (count - 1)) * inner);
  };
  const places = names.map((_, i) => at(i));

  const thick = down ? thickness : Math.min(40, Math.max(2, (slot * 0.7) / many - 2));
  const group = many * (thick + 2) - 2;

  /** The names below that have room, each with its place. */
  const below: { text: string; at: number }[] = [];
  if (across)
    for (const v of across.at) {
      const text = short(v, Math.max(Math.abs(across.from), Math.abs(across.to)));
      const x = box.left + 6 + ((v - across.from) / (across.to - across.from)) * inner;
      below.push({ text, at: x });
    }
  else if (time) {
    // The last one has its name, and those before it that have room.
    const room = Math.max(...names.map(wide)) + 12;
    for (let i = count - 1; i >= 0; i--)
      if (!below[0] || below[0].at - places[i]! >= room)
        below.unshift({ text: names[i]!, at: places[i]! });
  } else if (!down) {
    const room = Math.min(Math.max(...names.map(wide)), 90) + 12;
    const every = Math.max(1, Math.ceil((room * count) / inner));
    names.forEach((name, i) => {
      if (i % every === 0) below.push({ text: cut(name, room), at: places[i]! });
    });
  }

  const nearest = (event: MouseEvent<SVGSVGElement>) => {
    const { left, top } = event.currentTarget.getBoundingClientRect();
    const to = down ? event.clientY - top : event.clientX - left;
    let best = 0;
    places.forEach((p, i) => {
      if (Math.abs(p - to) < Math.abs(places[best]! - to)) best = i;
    });
    return best;
  };
  const point = (event: MouseEvent<SVGSVGElement>) => setPointed(nearest(event));
  const press = (at: number) => opens(at === open ? undefined : at);
  const place = pointed === undefined ? undefined : places[pointed]!;
  /** How far from there what it says begins, beside the bars. */
  const off = 10 + (bars ? group / 2 : 0);
  const right = !down && place !== undefined && place > width / 2;

  return (
    <div className="relative">
      <svg
        width={width}
        height={height}
        tabIndex={0}
        role="img"
        aria-label={`${of.title || "Chart"}. The arrow keys read its values, Enter opens one.`}
        className="block cursor-pointer [&:not(:focus-visible)]:outline-none touch-pan-y text-[12px] tabular-nums"
        onPointerMove={point}
        onPointerDown={point}
        onClick={(event) => press(nearest(event))}
        onPointerLeave={(event) => event.pointerType === "mouse" && setPointed(undefined)}
        onBlur={() => setPointed(undefined)}
        onKeyDown={(event) => {
          const by = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
          if (event.key === "Escape") {
            setPointed(undefined);
            opens();
          }
          if (event.key === "Enter" && pointed !== undefined) press(pointed);
          if (!by) return;
          event.preventDefault();
          setPointed((was) => {
            if (was === undefined) return by > 0 ? 0 : count - 1;
            return Math.min(Math.max(was + by, 0), count - 1);
          });
        }}
      >
        {(plain ? [] : scale.at).map((v, i) => (
          <g key={i}>
            <line
              className="stroke-line"
              {...(down
                ? { x1: along(v), x2: along(v), y1: box.top, y2: box.bottom }
                : { x1: box.left, x2: box.right, y1: along(v), y2: along(v) })}
            />
            <text
              className="fill-muted"
              {...(down
                ? { x: along(v), y: box.bottom + 16, textAnchor: "middle" }
                : { x: box.left - 8, y: along(v), dy: "0.35em", textAnchor: "end" })}
            >
              {marks[i]}
            </text>
          </g>
        ))}
        {second?.at.map((v, i) => (
          <text
            key={i}
            className="fill-muted"
            x={width}
            y={up(
              v,
              of.series.findIndex((s) => s.right),
            )}
            dy="0.35em"
            textAnchor="end"
          >
            {seconds![i]}
          </text>
        ))}
        {[...new Set([open, pointed])].map(
          (i) =>
            i !== undefined &&
            (bars ? (
              <rect
                key={i}
                className="fill-hover"
                {...(down
                  ? { x: 0, width, y: places[i]! - slot / 2, height: slot }
                  : {
                      x: places[i]! - slot / 2,
                      width: slot,
                      y: box.top,
                      height: box.bottom - box.top,
                    })}
              />
            ) : (
              <line
                key={i}
                className="stroke-edge"
                x1={places[i]}
                x2={places[i]}
                y1={box.top}
                y2={box.bottom}
              />
            )),
        )}
        {below.map((name, i) => (
          <text
            key={i}
            className="fill-muted"
            x={Math.min(Math.max(name.at, wide(name.text) / 2), width - wide(name.text) / 2)}
            y={box.bottom + 18}
            textAnchor="middle"
          >
            {name.text}
          </text>
        ))}
        {down &&
          names.map((name, i) => (
            <text
              key={i}
              className="fill-text"
              x={nameRoom - 8}
              y={places[i]}
              dy="0.35em"
              textAnchor="end"
            >
              {cut(name, nameRoom - (of.notes ? 18 : 10))}
            </text>
          ))}
        {/* Lines are drawn over the bars. */}
        {of.series
          .map((series, s) => ({ series, s }))
          .sort((a, b) => Number(!!a.series.line) - Number(!!b.series.line))
          .map(({ series, s }) => {
            const [, fill, stroke] = COLOURS[paint[s]!]!;
            const ys = ends[s]!.map((v) => v && up(v[1], s));
            const from = ends[s]!.map((v) => along(v?.[0] ?? 0));
            const lined = of.type === "line" || !!series.line;
            if (bars && !lined)
              return (
                <g
                  key={s}
                  data-tied={tieOf(series.name)}
                  className={`${fill} ${down ? "grow-across" : "grow-up"}`}
                  style={{ transformOrigin: down ? `${along(0)}px 0` : `0 ${along(0)}px` }}
                >
                  {ys.map(
                    (y, i) =>
                      y !== undefined && (
                        <path
                          key={i}
                          {...(all === 1 &&
                            of.look !== undefined &&
                            of.look !== i && { className: "fill-edge", fillOpacity: 0.45 })}
                          d={bar(
                            down,
                            places[i]! - group / 2 + slots[s]! * (thick + 2),
                            thick,
                            from[i]!,
                            y,
                          )}
                        />
                      ),
                  )}
                </g>
              );
            const alone = (i: number) => ys[i - 1] === undefined && ys[i + 1] === undefined;
            return (
              <g key={s} data-tied={tieOf(series.name)}>
                {!series.line &&
                  lined &&
                  (of.stack || all === 1) &&
                  ys.every((y) => y !== undefined) && (
                    <path
                      className={fill}
                      fillOpacity={of.stack ? 0.55 : 0.12}
                      d={`${line(places, ys)}${places
                        .map((x, i) => `L${x} ${of.stack ? from[i] : box.bottom}`)
                        .reverse()
                        .join("")}Z`}
                    />
                  )}
                {lined && (
                  <path
                    className={`fill-none stroke-2 ${stroke}`}
                    strokeLinejoin="round"
                    strokeLinecap="round"
                    d={line(places, ys)}
                  />
                )}
                {ys.map(
                  (y, i) =>
                    y !== undefined &&
                    (of.type === "point" ||
                      i === pointed ||
                      i === open ||
                      i === of.look ||
                      alone(i)) && (
                      <circle
                        key={i}
                        className={`stroke-bg stroke-2 ${fill}`}
                        cx={places[i]}
                        cy={y}
                        r={i === pointed ? 6 : 5}
                      />
                    ),
                )}
              </g>
            );
          })}
        {named &&
          of.series.map((series, s) => (
            <text
              key={s}
              data-tied={tieOf(series.name)}
              className="fill-text"
              x={box.right + 2}
              y={lasts[s]}
              dy="0.35em"
            >
              {cut(series.name, 120)}
            </text>
          ))}
        {[...(of.notes?.keys() ?? [])].map((i) => {
          // A place with more to say has a point beside its name.
          const at = down ? { cx: 4, cy: places[i] } : { cx: places[i], cy: box.bottom + 4 };
          return <circle key={i} className="fill-accent" r={2.5} {...at} />;
        })}
        {tags.map((tag, i) => {
          const v = of.series[0]!.y[i];
          if (v === null || v === undefined || !tag) return null;
          if (!down && said && wide(tag) > slot) return null;
          const half = wide(tag) / 2;
          return (
            <text
              key={i}
              className={`halo fill-text ${i === of.look ? "font-semibold" : ""}`}
              {...(down
                ? { x: along(v) + 6, y: places[i], dy: "0.35em" }
                : {
                    x: Math.min(Math.max(places[i]!, half), width - half),
                    y: along(v) - (bars ? 6 : 10),
                    textAnchor: "middle",
                  })}
            >
              {tag}
            </text>
          );
        })}
      </svg>
      {!down && of.axes?.[0] && <p className="text-center text-xs text-muted">{of.axes[0]}</p>}
      <div role="status">
        {pointed !== undefined && pointed !== open && (
          <div
            className="pointer-events-none absolute z-10 rounded-md border border-line bg-bg px-2.5 py-1.5 text-[13px]"
            style={
              down
                ? // Below its row, or above it for the last ones.
                  place! > height / 2
                  ? { right: 4, bottom: height - place! + slot / 2 + 4 }
                  : { right: 4, top: place! + slot / 2 + 4 }
                : {
                    top: 4,
                    ...(right ? { right: width - place! + off } : { left: place! + off }),
                  }
            }
          >
            <p className="font-semibold">{names[pointed]}</p>
            {of.series.map((series, s) => (
              <p key={s} className="flex items-baseline gap-1.5">
                {all > 1 && (
                  <span className={`size-2 shrink-0 rounded-full ${COLOURS[paint[s]!]![0]}`} />
                )}
                <span className="tabular-nums">
                  {of.index && ends[s]![pointed] && `${shown(ends[s]![pointed]![1])}: `}
                  {value(series.y[pointed]!, series.unit ?? of.unit)}
                </span>
                <span className="text-muted">{series.name}</span>
              </p>
            ))}
            {of.stack && <p className="tabular-nums">{total(of, pointed)}</p>}
            {of.notes?.has(pointed) && <p className="text-muted">Press for more</p>}
          </div>
        )}
      </div>
    </div>
  );
}

const TALL = 20;

/** A value for each name across and down, darker the more it is. */
function Heat({ of, width }: { of: Chart; width: number }) {
  const [pointed, setPointed] = useState<[number, number]>();
  const names = of.x.map(String);
  const all = of.series.flatMap((s) => s.y.filter((v) => v !== null));
  const [least, most] = [Math.min(...all), Math.max(...all)];
  const side = Math.min(Math.max(...of.series.map((s) => wide(s.name))), width * 0.3) + 16;
  const slot = (width - side) / names.length;
  const every = Math.max(1, Math.ceil((Math.min(Math.max(...names.map(wide)), 90) + 8) / slot));
  const bottom = of.series.length * TALL;
  const gap = slot > 6 ? 1 : 0;
  const within = (at: number, count: number) => Math.min(Math.max(at, 0), count - 1);
  const point = (event: MouseEvent<SVGSVGElement>) => {
    const { left, top } = event.currentTarget.getBoundingClientRect();
    setPointed([
      within(Math.floor((event.clientX - left - side) / slot), names.length),
      within(Math.floor((event.clientY - top) / TALL), of.series.length),
    ]);
  };
  const [x, y] = pointed ?? [0, 0];
  return (
    <div className="relative">
      <svg
        width={width}
        height={bottom + 20}
        tabIndex={0}
        role="img"
        aria-label={`${of.title || "Heat map"}. The arrow keys read its values.`}
        className="block touch-pan-y text-[12px] tabular-nums [&:not(:focus-visible)]:outline-none"
        onPointerMove={point}
        onPointerDown={point}
        onPointerLeave={(event) => event.pointerType === "mouse" && setPointed(undefined)}
        onBlur={() => setPointed(undefined)}
        onKeyDown={(event) => {
          if (event.key === "Escape") setPointed(undefined);
          const by = {
            ArrowRight: [1, 0],
            ArrowDown: [0, 1],
            ArrowLeft: [-1, 0],
            ArrowUp: [0, -1],
          }[event.key];
          if (!by) return;
          event.preventDefault();
          setPointed(
            pointed
              ? [within(x + by[0]!, names.length), within(y + by[1]!, of.series.length)]
              : [0, 0],
          );
        }}
      >
        {of.series.map((s, r) => (
          <g key={r} data-tied={tieOf(s.name)}>
            <text
              className="fill-muted"
              x={side - 8}
              y={(r + 0.5) * TALL}
              dy="0.35em"
              textAnchor="end"
            >
              {cut(s.name, side - 8)}
            </text>
            {s.y.map(
              (v, c) =>
                v !== null && (
                  <rect
                    key={c}
                    className="fill-chart-1"
                    fillOpacity={most === least ? 1 : 0.08 + (0.92 * (v - least)) / (most - least)}
                    x={side + c * slot}
                    y={r * TALL}
                    width={slot - gap}
                    height={TALL - gap}
                  />
                ),
            )}
          </g>
        ))}
        {names.map(
          (name, c) =>
            c % every === 0 && (
              <text
                key={c}
                className="fill-muted"
                x={Math.min(side + (c + 0.5) * slot, width - wide(cut(name, 90)) / 2)}
                y={bottom + 14}
                textAnchor="middle"
              >
                {cut(name, 90)}
              </text>
            ),
        )}
        {of.look !== undefined && (
          <rect
            className="fill-none stroke-text"
            x={side + of.look * slot}
            y={0.5}
            width={slot - gap}
            height={bottom - 1}
          />
        )}
        {pointed && (
          <rect
            className="fill-none stroke-text stroke-2"
            x={side + x * slot}
            y={y * TALL}
            width={slot - gap}
            height={TALL - gap}
          />
        )}
      </svg>
      <div role="status">
        {pointed && (
          <div
            className="pointer-events-none absolute z-10 rounded-md border border-line bg-bg px-2.5 py-1.5 text-[13px]"
            style={{
              ...(x > names.length / 2
                ? { right: width - side - x * slot + 8 }
                : { left: side + (x + 1) * slot + 8 }),
              top: Math.min(y * TALL, bottom - 40),
            }}
          >
            <p className="font-semibold">{value(of.series[y]!.y[x]!, of.unit)}</p>
            <p className="text-muted">{`${of.series[y]!.name} · ${names[x]}`}</p>
          </div>
        )}
      </div>
      <p className="flex items-center justify-end gap-1.5 text-xs text-muted tabular-nums">
        {shown(least)}
        {[0.08, 0.4, 0.7, 1].map((c) => (
          <span key={c} className="h-2 w-4 bg-chart-1" style={{ opacity: c }} />
        ))}
        {shown(most)}
      </p>
    </div>
  );
}

/** What the parts at a place come to. */
const total = (of: Chart, at: number) => {
  const sum = of.series.reduce((all, s) => all + (s.line ? 0 : (s.y[at] ?? 0)), 0);
  return `${value(Number(sum.toPrecision(12)), of.unit)} in all`;
};

/** What there is to know of place `at`, under the chart. */
function Opened({ of, at, close }: { of: Chart; at: number; close: () => void }) {
  const x = of.x[at]!;
  const paint = colours(of);
  return (
    <section
      aria-label="Detail"
      className="mt-2 flex items-start gap-3 rounded-md bg-panel px-3 py-2 text-sm"
    >
      <div className="grow">
        <p className="font-semibold">{typeof x === "number" ? shown(x) : x}</p>
        {of.series.map((series, s) => {
          const more = [
            of.type === "line" ? change(series.y, at) : "",
            standing(series.y, at),
          ].filter(Boolean);
          return (
            <p key={s} className="flex flex-wrap items-baseline gap-x-1.5">
              {of.series.length > 1 && (
                <span className={`size-2 shrink-0 rounded-full ${COLOURS[paint[s]!]![0]}`} />
              )}
              <span className="tabular-nums">{value(series.y[at]!, series.unit ?? of.unit)}</span>
              <span className="text-muted">
                {[series.name, ...more].filter(Boolean).join(" · ")}
              </span>
            </p>
          );
        })}
        {of.stack && <p className="tabular-nums">{total(of, at)}</p>}
        {of.notes?.has(at) && <p className="mt-1">{of.notes.get(at)}</p>}
      </div>
      <button className="button shrink-0" onClick={close}>
        Close
      </button>
    </section>
  );
}

const value = (v: number | null, unit: string) =>
  v === null ? "no value" : `${shown(v)}${unit && ` ${unit}`}`;

function Values({ of }: { of: Chart }) {
  const cell = "border-b border-line py-1.5 pr-5 text-left align-top";
  return (
    <div className="max-h-96 overflow-auto">
      <table className="tabular-nums">
        <thead>
          <tr>
            <th className={cell}>
              <span className="sr-only">Of</span>
            </th>
            {of.series.map((s, i) => (
              <th key={i} className={`${cell} font-semibold`}>
                {s.name || "Value"}
                {(s.unit ?? of.unit) && ` (${s.unit ?? of.unit})`}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {of.x.map((x, i) => (
            <tr key={i} className="last:*:border-0">
              <th className={`${cell} font-normal`} scope="row">
                {typeof x === "number" ? shown(x) : x}
              </th>
              {of.series.map((s, n) => (
                <td key={n} className={cell}>
                  {s.y[i] === null ? "" : shown(s.y[i]!)}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** A chart that is still being written: what is below does not move much when
 * it is drawn. */
export function Drawing() {
  return (
    <div
      className="flex items-center justify-center rounded-md bg-panel text-[13px] text-muted"
      style={{ height: HEIGHT }}
    >
      Drawing a chart
    </div>
  );
}

/** Fewer values than this are a table. */
const FEW = 4;

/** What `text` says as a chart, or `otherwise` if it is none. */
export const Charted = memo(function Charted({
  text,
  otherwise,
}: {
  text: string;
  otherwise: React.ReactNode;
}) {
  const of = useMemo(() => chart(text), [text]);
  return of ? <Changed of={of} /> : otherwise;
});

/** A chart, and what it was before an answer changed it, a press away. */
function Changed({ of }: { of: Chart }) {
  const [at, versions] = useVersions(of);
  const [back, setBack] = useState(0);
  const last = versions.length - 1;
  const seen = last - Math.min(back, last);
  const button = "button disabled:invisible";
  return (
    <div ref={at}>
      <Whole key={seen} of={versions[seen]!} />
      {last > 0 && (
        <div
          role="group"
          aria-label="Versions of the chart"
          className="flex items-center gap-1 text-[13px] text-muted tabular-nums"
        >
          <button
            className={button}
            aria-label="Version before"
            disabled={seen === 0}
            onClick={() => setBack(last - seen + 1)}
          >
            ‹
          </button>
          <span role="status">
            Version {seen + 1} of {last + 1}
          </span>
          <button
            className={button}
            aria-label="Version after"
            disabled={seen === last}
            onClick={() => setBack(last - seen - 1)}
          >
            ›
          </button>
        </div>
      )}
    </div>
  );
}

function Whole({ of: written }: { of: Chart }) {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [way, setWay] = useState(() => wayOf(written));
  const of = seen(written, way);
  const paint = colours(of);
  // A few values are read sooner than they are seen.
  const few = of.x.length * of.series.length < FEW;
  const [asTable, setAsTable] = useState(few);
  const [open, setOpen] = useState<number>();
  const [legend, setLegend] = useState(true);
  // What the values are, unless the title says it.
  const [, valued = ""] = of.axes ?? [];
  const told = of.title.toLowerCase().includes(valued.toLowerCase());
  const values = of.index
    ? `the first of each is 100`
    : [told ? "" : valued, of.unit].filter(Boolean).join(", ");
  const rows = () =>
    table([
      [of.axes?.[0] ?? "", ...of.series.map((s) => s.name || of.axes?.[1] || "Value")],
      ...of.x.map((x, i) => [x, ...of.series.map((s) => s.y[i]!)]),
    ]);
  const image = async () => {
    const svg = box.current!.querySelector("svg")!;
    const ground = getComputedStyle(document.body).backgroundColor;
    save(await picture(svg, ground), named(of.title, "png"));
  };
  useLayoutEffect(() => {
    const wide = () => setWidth(box.current!.clientWidth);
    wide();
    const watch = new ResizeObserver(wide);
    watch.observe(box.current!);
    return () => watch.disconnect();
  }, []);
  return (
    <figure ref={box} className="has-tools">
      <div className="relative mb-1">
        <div className="flex grow flex-wrap items-baseline gap-x-4">
          <figcaption>
            <span className="font-semibold">{of.title}</span>
            {values && <span className="text-[13px] text-muted"> {values}</span>}
          </figcaption>
          {!asTable && legend && of.type !== "heat" && of.series.length > 1 && (
            <ul className="flex flex-wrap gap-x-4 gap-y-1 text-[13px]">
              {of.series.map((s, i) => (
                <li key={i} data-tied={tieOf(s.name)} className="flex items-baseline gap-1.5">
                  <span
                    className={`shrink-0 rounded-full ${s.line ? "h-0.5 w-3 self-center" : "size-2"} ${COLOURS[paint[i]!]![0]}`}
                  />
                  {s.name || `Series ${i + 1}`}
                  {(s.right || s.unit) && (
                    <span className="text-muted">
                      {[s.unit, s.right && "right axis"].filter(Boolean).join(", ")}
                    </span>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
        <div className="tools absolute top-0 right-0 flex gap-1 rounded-md bg-bg pl-2">
          {!asTable && isParted(of) && (
            <select
              className="button"
              aria-label="Scale"
              value={way}
              onChange={(event) => setWay(event.target.value as Way)}
            >
              <option value="one">One scale</option>
              <option value="two">Two scales</option>
              {isIndexed(of) && <option value="index">Each from 100</option>}
            </select>
          )}
          {!few && (
            <button className="button" onClick={() => setAsTable(!asTable)}>
              {asTable ? "Chart" : "Table"}
            </button>
          )}
          {!asTable && (
            <button className="button" title="Save the picture" onClick={() => void image()}>
              PNG
            </button>
          )}
          <button
            className="button"
            title="Save the values"
            onClick={() => save(new Blob([rows()], { type: "text/csv" }), named(of.title, "csv"))}
          >
            CSV
          </button>
        </div>
      </div>
      {asTable ? (
        <Values of={of} />
      ) : (
        <div className="max-h-[480px] overflow-y-auto overflow-x-hidden">
          {width > 0 &&
            (of.type === "heat" ? (
              <Heat of={of} width={width} />
            ) : (
              <Plot of={of} width={width} open={open} opens={setOpen} legend={setLegend} />
            ))}
        </div>
      )}
      {!asTable && open !== undefined && (
        <Opened of={of} at={open} close={() => setOpen(undefined)} />
      )}
    </figure>
  );
}
