import { memo, type MouseEvent, useLayoutEffect, useRef, useState } from "react";
import { axis, change, type Chart, chart, short, shown, standing } from "./chart.ts";
import { named, picture, save, table } from "./saved.ts";
import { tieOf } from "./tied.ts";

/** Of each series by its place, never by its value: `page.css` has them. */
const COLOURS = [
  ["bg-chart-1", "fill-chart-1", "stroke-chart-1"],
  ["bg-chart-2", "fill-chart-2", "stroke-chart-2"],
  ["bg-chart-3", "fill-chart-3", "stroke-chart-3"],
  ["bg-chart-4", "fill-chart-4", "stroke-chart-4"],
  ["bg-chart-5", "fill-chart-5", "stroke-chart-5"],
  ["bg-chart-6", "fill-chart-6", "stroke-chart-6"],
] as const;

/** Height of a chart that does not grow with its rows. */
const HEIGHT = 180;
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

/** What is drawn. A press on a place `opens` it, and again closes it. */
function Plot({
  of,
  width,
  open,
  opens,
}: {
  of: Chart;
  width: number;
  open?: number;
  opens: (place?: number) => void;
}) {
  const [pointed, setPointed] = useState<number>();
  const names = of.x.map((x) => (typeof x === "number" ? shown(x) : x));
  const values = of.series.flatMap((s) => s.y.filter((v) => v !== null));
  const bars = of.type === "bar";
  const scale = axis(values, bars);
  const most = Math.max(Math.abs(scale.from), Math.abs(scale.to));
  const marks = scale.at.map((v) => short(v, most));
  const side = Math.max(...marks.map(wide)) + 10;
  const count = names.length;
  const many = of.series.length;

  // Each bar has its value at its end when there are few.
  const said = bars && many === 1 && count <= 12 && scale.from >= 0;
  // Such bars lie down, a line of text each, but for what follows in time. So
  // do those whose names have no room below them.
  const each = (width - side - 8) / count;
  const inTime = names.every((name) => /^\D{0,4}\d/.test(name));
  const down =
    bars && ((said && !inTime) || Math.max(...names.map(wide)) > each - 6 || each < many * 6 + 6);
  // What is said at each bar needs no axis.
  const plain = down && said;
  const nameRoom = down
    ? Math.min(Math.max(...names.map(wide)), width * 0.35) + (of.notes ? 18 : 10)
    : side;
  const thickness = down ? (plain ? 14 : Math.min(BAR, Math.max(8, 26 - 4 * many))) : 0;
  const row = down ? many * (thickness + 2) + 10 : 0;
  // Of many, the highest has it, and the one that the answer is about.
  const only = many === 1 && of.type !== "point" ? of.series[0]!.y : [];
  const highest = only.indexOf(Math.max(...only.filter((v) => v !== null)));
  const tags = only.map((v, i) =>
    v !== null && (said || i === of.look || (i === highest && of.look === undefined && v > 0))
      ? shown(v)
      : "",
  );
  const tagRoom = tags.length ? Math.max(...tags.map(wide)) + 8 : 0;

  const box = down
    ? { left: nameRoom, right: width - Math.max(tagRoom, 12), top: 4, bottom: 4 + row * count }
    : { left: side, right: width - 8, top: tags.length ? 20 : 8, bottom: HEIGHT - 24 };
  const height = plain ? box.bottom + 4 : down ? box.bottom + 22 : HEIGHT;
  // Without an axis the longest bar has all the room.
  const to = plain ? Math.max(...values) || 1 : scale.to;
  const part = (v: number) => (v - scale.from) / (to - scale.from);
  const along = (v: number) =>
    down
      ? box.left + part(v) * (box.right - box.left)
      : box.bottom - part(v) * (box.bottom - box.top);

  /** Where each x is, across the chart. */
  const numbers = typeof of.x[0] === "number" ? (of.x as number[]) : undefined;
  const across = numbers && axis(numbers, false);
  const inner = box.right - box.left - 12;
  const slot = down ? row : (box.right - box.left) / count;
  const at = (i: number) => {
    if (down) return box.top + (i + 0.5) * slot;
    if (bars) return box.left + (i + 0.5) * slot;
    if (across)
      return box.left + 6 + ((numbers![i]! - across.from) / (across.to - across.from)) * inner;
    return box.left + 6 + (count === 1 ? inner / 2 : (i / (count - 1)) * inner);
  };
  const places = names.map((_, i) => at(i));

  const thick = down ? thickness : Math.min(24, Math.max(2, (slot * 0.75) / many - 2));
  const group = many * (thick + 2) - 2;

  /** The names below that have room, each with its place. */
  const below: { text: string; at: number }[] = [];
  if (across)
    for (const v of across.at) {
      const text = short(v, Math.max(Math.abs(across.from), Math.abs(across.to)));
      const x = box.left + 6 + ((v - across.from) / (across.to - across.from)) * inner;
      below.push({ text, at: x });
    }
  else if (!down) {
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
  const beside = 10 + (bars ? group / 2 : 0);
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
              className={v === 0 && bars ? "stroke-edge" : "stroke-line"}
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
        {of.series.map((series, s) => {
          const [, fill, stroke] = COLOURS[s]!;
          const ys = series.y.map((v) => (v === null ? undefined : along(v)));
          if (bars)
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
                        fillOpacity={of.look === undefined || of.look === i ? 1 : 0.45}
                        d={bar(down, places[i]! - group / 2 + s * (thick + 2), thick, along(0), y)}
                      />
                    ),
                )}
              </g>
            );
          const alone = (i: number) => ys[i - 1] === undefined && ys[i + 1] === undefined;
          return (
            <g key={s} data-tied={tieOf(series.name)}>
              {of.type === "line" && many === 1 && ys.every((y) => y !== undefined) && (
                <path
                  className={fill}
                  fillOpacity={0.12}
                  d={`${line(places, ys)}L${places.at(-1)} ${box.bottom}L${places[0]} ${box.bottom}Z`}
                />
              )}
              {of.type === "line" && (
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
                    ...(right ? { right: width - place! + beside } : { left: place! + beside }),
                  }
            }
          >
            <p className="font-semibold">{names[pointed]}</p>
            {of.series.map((series, s) => (
              <p key={s} className="flex items-baseline gap-1.5">
                {many > 1 && <span className={`size-2 shrink-0 rounded-full ${COLOURS[s]![0]}`} />}
                <span className="tabular-nums">{value(series.y[pointed]!, of.unit)}</span>
                <span className="text-muted">{series.name}</span>
              </p>
            ))}
            {of.notes?.has(pointed) && <p className="text-muted">Press for more</p>}
          </div>
        )}
      </div>
    </div>
  );
}

/** What there is to know of place `at`, under the chart. */
function Opened({ of, at, close }: { of: Chart; at: number; close: () => void }) {
  const x = of.x[at]!;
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
                <span className={`size-2 shrink-0 rounded-full ${COLOURS[s]![0]}`} />
              )}
              <span className="tabular-nums">{value(series.y[at]!, of.unit)}</span>
              <span className="text-muted">
                {[series.name, ...more].filter(Boolean).join(" · ")}
              </span>
            </p>
          );
        })}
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
                {of.unit && ` (${of.unit})`}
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
  const of = chart(text);
  return of ? <Whole of={of} /> : otherwise;
});

function Whole({ of }: { of: Chart }) {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  // A few values are read sooner than they are seen.
  const few = of.x.length * of.series.length < FEW;
  const [asTable, setAsTable] = useState(few);
  const [open, setOpen] = useState<number>();
  // What the values are, unless the title says it.
  const [, valued = ""] = of.axes ?? [];
  const told = of.title.toLowerCase().includes(valued.toLowerCase());
  const values = [told ? "" : valued, of.unit].filter(Boolean).join(", ");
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
      <div className="mb-1 flex items-center gap-3">
        <figcaption className="grow">
          <span className="font-semibold">{of.title}</span>
          {values && <span className="text-[13px] text-muted"> {values}</span>}
        </figcaption>
        <div className="tools flex shrink-0 gap-1">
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
      {!asTable && of.series.length > 1 && (
        <ul className="mb-2 flex flex-wrap gap-x-4 gap-y-1 text-[13px]">
          {of.series.map((s, i) => (
            <li key={i} data-tied={tieOf(s.name)} className="flex items-baseline gap-1.5">
              <span className={`size-2 shrink-0 rounded-full ${COLOURS[i]![0]}`} />
              {s.name || `Series ${i + 1}`}
            </li>
          ))}
        </ul>
      )}
      {asTable ? (
        <Values of={of} />
      ) : (
        <div className="max-h-[480px] overflow-y-auto overflow-x-hidden">
          {width > 0 && <Plot of={of} width={width} open={open} opens={setOpen} />}
        </div>
      )}
      {!asTable && open !== undefined && (
        <Opened of={of} at={open} close={() => setOpen(undefined)} />
      )}
    </figure>
  );
}
