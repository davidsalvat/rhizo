import { Fragment, memo, type ReactNode, useLayoutEffect, useRef, useState } from "react";
import { diagram, type Diagram, type Edge, type Flow, type Sequence } from "./diagram.ts";
import { Icon } from "./icons.tsx";
import {
  BEFORE,
  type Box,
  type Drawn,
  flowAt,
  ICON,
  isChain,
  LINE,
  type Lines,
  type Measure,
  type Point,
  sequenceAt,
} from "./layout.ts";

import { along, eased, followed, holdAt, pointAt, type Stage } from "./play.ts";
import { Played } from "./player.tsx";
import { tieOf } from "./tied.ts";

/** No text is smaller than this part of its size; what is wider is moved. */
const LEAST = 0.8;
const TEXT = 14;
/** Room around a drawing for the frame of what is at its edge. */
const EDGE = 5;

/** What `text` says as a diagram, or `otherwise` if it is none. */
export const Diagrammed = memo(
  function Diagrammed({ text, otherwise }: { text: string; otherwise: ReactNode }) {
    const of = diagram(text);
    return of ? <Whole of={of} /> : otherwise;
  },
  (a, b) => a.text === b.text,
);

let pen: CanvasRenderingContext2D | undefined;

/** How wide a text is in the letters of `box`. */
function measured(box: Element): Measure {
  pen ??= document.createElement("canvas").getContext("2d")!;
  pen.font = `${TEXT}px ${getComputedStyle(box).fontFamily}`;
  return (text) => pen!.measureText(text).width;
}

function Whole({ of }: { of: Diagram }) {
  const box = useRef<HTMLElement>(null);
  const [drawn, setDrawn] = useState<ReactNode>();
  useLayoutEffect(() => {
    let last = 0;
    const draw = () => {
      const room = box.current!.clientWidth;
      // One in a slide that is not seen has no room.
      if (!room || room === last) return;
      last = room;
      const measure = measured(box.current!);
      if (of.type === "sequence") {
        // In narrower lines if there is less room.
        const widths = [170, 120, 80].map((most) => sequenceAt(of, measure, most));
        const at = widths.find((at) => at.w * LEAST <= room) ?? widths.at(-1)!;
        const way = asked(at);
        setDrawn(
          <Moved {...at} way={way} room={room} name={sequenceSaid(of)} under={<Rows of={at} />} />,
        );
        return;
      }
      // What does not fit from left to right may from the top down; a chain
      // is in one row wherever it has room, so the text stays near.
      const row = of.across || isChain(of) ? flowAt(of, true, measure) : undefined;
      const fits = row && row.w * (of.across ? LEAST : 1) + 2 * EDGE <= room;
      const at = fits ? row : flowAt(of, false, measure);
      // A chain whose arrows say nothing has no way to show: a movement would
      // only say that each leads to the next.
      const way = wayOf(at, isChain(of) ? [] : followed(of));
      setDrawn(
        <Moved
          {...at}
          way={way}
          room={room}
          name={flowSaid(of)}
          under={<Arrows of={at} />}
          over={<Boxes of={at} />}
        />,
      );
    };
    draw();
    const watch = new ResizeObserver(draw);
    watch.observe(box.current!);
    // Its letters may have other widths once they are here.
    void document.fonts.ready.then(() => box.current && ((last = 0), draw()));
    return () => watch.disconnect();
  }, [of]);
  return (
    <figure ref={box} className="overflow-x-auto">
      {drawn}
    </figure>
  );
}

/** What a reader that does not see it is told. */
function flowSaid({ whole, edges }: Flow): string {
  const names = new Map<string, string>();
  const all = (g: Flow["whole"]) => {
    names.set(g.id, g.title);
    g.nodes.forEach((n) => names.set(n.id, n.text));
    g.groups.forEach(all);
  };
  all(whole);
  const said = edges.map(
    (e) => `${names.get(e.from)} to ${names.get(e.to)}${e.text && `: ${e.text}`}`,
  );
  return `Diagram. ${said.length ? said.join(". ") : [...names.values()].filter(Boolean).join(", ")}`;
}

function sequenceSaid({ who, rows }: Sequence): string {
  const said = rows.map((r) =>
    r.kind === "message"
      ? `${who[r.from]} to ${who[r.to]}: ${r.text}`
      : r.kind === "close"
        ? ""
        : r.text,
  );
  return `Sequence. ${said.filter(Boolean).join(". ")}`;
}

function Plane({
  w,
  h,
  room,
  name,
  children,
}: Pick<Drawn, "w" | "h"> & { room: number; name: string; children: ReactNode }) {
  const [wide, high] = [w + 2 * EDGE, h + 2 * EDGE];
  const size = Math.min(1, Math.max(LEAST, room / wide));
  return (
    <svg
      role="img"
      aria-label={name}
      width={wide * size}
      height={high * size}
      viewBox={`${-EDGE} ${-EDGE} ${wide} ${high}`}
      fontSize={TEXT}
      className="mx-auto block"
    >
      {children}
    </svg>
  );
}

/** What moves at once: along `points` to the box `to`. */
type Way = { points: Point[]; to?: Box }[];
type Ways = { stages: Stage[]; goes: Way[] };

function wayOf(at: Drawn, waves: Edge[][]): Ways {
  const texts = new Map(at.nodes.map(({ node, lines }) => [node.id, lines]));
  const boxes = new Map<string, Box>(at.nodes.map((n) => [n.node.id, n]));
  const drawn = new Map(at.edges.map((e) => [e.edge, e]));
  const goes = waves.map((wave) =>
    wave.map((edge) => ({ ...drawn.get(edge)!, to: boxes.get(edge.to) })),
  );
  const stages = goes.map((way) => ({
    move: Math.max(...way.map((w) => along(w.points))),
    hold: holdAt(way.flatMap((w) => [...(w.label?.lines ?? []), ...(texts.get(w.edge.to) ?? [])])),
  }));
  return { stages, goes };
}

function asked(at: Lines): Ways {
  const goes = at.rows.flatMap((row) => {
    if (row.kind !== "message") return [];
    const { from, to, y, text } = row;
    const own: Point[] = [
      [from, y - 16],
      [from + 20, y - 16],
      [from + 20, y],
      [to, y],
    ];
    const points: Point[] =
      from === to
        ? own
        : [
            [from, y],
            [to, y],
          ];
    return { points, lines: text.lines, to: at.who.find((w) => w.at === to) };
  });
  const stages = goes.map(({ points, lines }) => ({ move: along(points), hold: holdAt(lines) }));
  return { stages, goes: goes.map((g) => [g]) };
}

/** A drawing whose arrows are followed one after another, all of it seen
 * meanwhile, `over` over what moves. With one arrow there is nothing to follow. */
function Moved({
  way: { stages, goes },
  under,
  over,
  ...plane
}: Omit<Parameters<typeof Plane>[0], "children"> & {
  way: Ways;
  under: ReactNode;
  over?: ReactNode;
}) {
  if (stages.length < 2)
    return (
      <Plane {...plane}>
        {under}
        {over}
      </Plane>
    );
  return (
    <Played stages={stages} rests>
      {(stage, part) => (
        <Plane {...plane}>
          {under}
          {stage !== undefined &&
            goes[stage]!.map(({ points, to }, i) => {
              const [x, y] = pointAt(points, eased(part));
              return (
                <g key={i} className="stroke-accent" fill="none" strokeWidth="2.5">
                  <path
                    d={`M${points.map((p) => p.join(" ")).join("L")}`}
                    pathLength="1"
                    strokeDasharray={`${eased(part)} 2`}
                  />
                  {part < 1 ? (
                    <circle cx={x} cy={y} r="5" className="fill-accent" />
                  ) : (
                    to && (
                      <rect x={to.x - 3} y={to.y - 3} width={to.w + 6} height={to.h + 6} rx="5" />
                    )
                  )}
                </g>
              );
            })}
          {over}
        </Plane>
      )}
    </Played>
  );
}

/** `lines` in the middle of `box`. */
function Words({ box, lines, className }: { box: Box; lines: string[]; className: string }) {
  const top = box.y + (box.h - lines.length * LINE) / 2;
  return (
    <text textAnchor="middle" className={className}>
      {lines.map((line, i) => (
        <tspan key={i} x={box.x + box.w / 2} y={top + i * LINE + 14}>
          {line}
        </tspan>
      ))}
    </text>
  );
}

/** The colour of an icon beside words of each. */
const INK: Record<string, string> = {
  "fill-text": "text-text",
  "fill-bg": "text-bg",
  "fill-on-accent": "text-on-accent",
};

/** A name in the middle of `box`, after its icon. Its words are wider
 * than measured if they are bold. */
function Name({
  box,
  lines,
  long,
  icon,
  className,
}: Parameters<typeof Words>[0] & { long: number; icon?: string }) {
  if (!icon) return <Words box={box} lines={lines} className={className} />;
  const wide = className.includes("bold") ? long * 1.05 : long;
  return (
    <>
      <g className={INK[className.split(" ")[0]!]}>
        <Icon
          name={icon}
          size={ICON}
          x={box.x + (box.w - wide - BEFORE) / 2}
          y={box.y + (box.h - ICON) / 2}
        />
      </g>
      <Words box={{ ...box, x: box.x + BEFORE / 2 }} lines={lines} className={className} />
    </>
  );
}

/** The head of an arrow that comes to `to` from the side of `from`. */
function Head({ from, to, faint }: { from: Point; to: Point; faint: boolean }) {
  const long = Math.hypot(to[0] - from[0], to[1] - from[1]) || 1;
  const [x, y] = [(to[0] - from[0]) / long, (to[1] - from[1]) / long];
  const at = (back: number, side: number) =>
    `${(to[0] - x * back - y * side).toFixed(1)} ${(to[1] - y * back + x * side).toFixed(1)}`;
  return (
    <path
      d={`M${at(0, 0)}L${at(8, 4.5)}L${at(8, -4.5)}Z`}
      className={faint ? "fill-edge" : "fill-text"}
    />
  );
}

/** Where the eye goes first: `choice` is what decides the way, `end` where it
 * ends. */
type Weight = "choice" | "end" | undefined;

function Shape({ at, weight }: { at: Drawn["nodes"][number]; weight: Weight }) {
  const { x, y, w, h, node } = at;
  const looks = weight === "end" ? "fill-accent" : "fill-panel stroke-edge";
  if (node.shape === "choice") {
    const [mx, my] = [x + w / 2, y + h / 2];
    return (
      <path
        d={`M${mx} ${y}L${x + w} ${my}L${mx} ${y + h}L${x} ${my}Z`}
        className="fill-bg stroke-accent"
        strokeWidth="2"
      />
    );
  }
  if (node.shape === "circle")
    return <circle cx={x + w / 2} cy={y + h / 2} r={w / 2} className={looks} />;
  if (node.shape === "store") {
    const lid = `a${w / 2} 6 0 0 0 ${w} 0`;
    return (
      <>
        <path d={`M${x} ${y + 6}v${h - 12}${lid}v${12 - h}`} className={looks} />
        <ellipse cx={x + w / 2} cy={y + 6} rx={w / 2} ry={6} className={looks} />
      </>
    );
  }
  return (
    <rect x={x} y={y} width={w} height={h} rx={node.shape === "round" ? 10 : 3} className={looks} />
  );
}

function Arrows({ of }: { of: Drawn }) {
  // What goes back is behind what goes on.
  const edges = of.edges.toSorted((a, b) => Number(b.back) - Number(a.back));
  return (
    <g data-way>
      {of.groups.map((g, i) => (
        <rect
          key={i}
          x={g.x}
          y={g.y}
          width={g.w}
          height={g.h}
          rx="3"
          className="fill-none stroke-line"
          strokeWidth="1.5"
        />
      ))}
      {edges.map(({ edge, points, back }, i) => (
        <Fragment key={i}>
          <path
            d={`M${points.map(([x, y]) => `${x.toFixed(1)} ${y.toFixed(1)}`).join("L")}`}
            className={`fill-none ${back ? "stroke-edge" : "stroke-text"}`}
            strokeWidth={back ? "1.25" : "1.5"}
            strokeDasharray={edge.dashed ? "4 4" : undefined}
          />
          {edge.head && <Head from={points.at(-2)!} to={points.at(-1)!} faint={back} />}
        </Fragment>
      ))}
    </g>
  );
}

function Boxes({ of }: { of: Drawn }) {
  const out = new Set(of.edges.map(({ edge }) => edge.from));
  const into = new Set(of.edges.map(({ edge }) => edge.to));
  const choices = new Set(of.nodes.filter((n) => n.node.shape === "choice").map((n) => n.node.id));
  // More of them would stand out from nothing.
  const ends = of.nodes.filter(
    ({ node: { id, shape } }) => into.has(id) && !out.has(id) && shape !== "store",
  );
  const weight = ({ node }: Drawn["nodes"][number]): Weight =>
    choices.has(node.id)
      ? "choice"
      : ends.length <= 2 && of.nodes.length > 2 && ends.some((e) => e.node === node)
        ? "end"
        : undefined;
  return (
    <>
      {of.edges.map(
        ({ label, edge }, i) =>
          label && (
            <Fragment key={i}>
              <rect x={label.x} y={label.y} width={label.w} height={label.h} className="fill-bg" />
              <Words
                box={label}
                lines={label.lines}
                className={choices.has(edge.from) ? "fill-text font-semibold" : "fill-muted"}
              />
            </Fragment>
          ),
      )}
      {of.groups.map((g, i) => (
        <Titled key={i} of={g} />
      ))}
      {of.nodes.map((at) => (
        <g key={at.node.id} data-box data-tied={tieOf(at.node.text)}>
          <Shape at={at} weight={weight(at)} />
          <Name
            long={at.long}
            icon={at.node.icon}
            box={at.node.shape === "store" ? { ...at, y: at.y + 6 } : at}
            lines={at.lines}
            className={
              {
                choice: "fill-text font-semibold",
                end: "fill-on-accent font-semibold",
                "": "fill-text",
              }[weight(at) ?? ""]
            }
          />
        </g>
      ))}
    </>
  );
}

/** The title of a group, over the arrows that go into it. */
function Titled({ of }: { of: Drawn["groups"][number] }) {
  const text = useRef<SVGGElement>(null);
  const [wide, setWide] = useState(0);
  useLayoutEffect(() => setWide(text.current!.getBBox().width), [of]);
  const at = { x: of.x + 10, y: of.y + 6, w: wide, h: LINE };
  return (
    <>
      <rect x={at.x - 4} y={at.y} width={wide + 8} height={LINE} className="fill-bg" />
      <g ref={text}>
        <Words box={at} lines={[of.title]} className="fill-muted" />
      </g>
    </>
  );
}

function Rows({ of }: { of: Lines }) {
  return (
    <>
      {of.who.map(({ at, h }, i) => (
        <line key={i} x1={at} x2={at} y1={h} y2={of.h} className="stroke-line" />
      ))}
      {of.frames.map((f, i) => (
        <Fragment key={i}>
          <rect
            x={f.x}
            y={f.y}
            width={f.w}
            height={f.h}
            rx="3"
            className="fill-none stroke-line"
            strokeWidth="1.5"
          />
          <Words
            box={{ ...f, y: f.y + 4, h: f.lines.length * LINE }}
            lines={f.lines}
            className="fill-muted"
          />
        </Fragment>
      ))}
      {of.rows.map((row, i) => {
        if (row.kind === "note")
          return (
            <Fragment key={i}>
              <rect
                x={row.box.x}
                y={row.box.y}
                width={row.box.w}
                height={row.box.h}
                rx="2"
                className="fill-hover"
              />
              <Words box={row.box} lines={row.lines} className="fill-text" />
            </Fragment>
          );
        if (row.kind === "else")
          return (
            <Fragment key={i}>
              <line
                x1={row.x}
                x2={row.x + row.w}
                y1={row.y}
                y2={row.y}
                className="stroke-line"
                strokeWidth="1.5"
              />
              <Words
                box={{ ...row, y: row.y + 4, h: row.lines.length * LINE }}
                lines={row.lines}
                className="fill-muted"
              />
            </Fragment>
          );
        const { from, to, y, text } = row;
        const own = from === to;
        return (
          <Fragment key={i}>
            <path
              d={own ? `M${from} ${y - 16}h20v16H${to}` : `M${from} ${y}H${to}`}
              className={`fill-none ${row.dashed ? "stroke-edge" : "stroke-text"}`}
              strokeWidth={row.dashed ? "1.25" : "1.5"}
              strokeDasharray={row.dashed ? "4 4" : undefined}
            />
            {row.head && (
              <Head from={[own ? from + 20 : from, y]} to={[to, y]} faint={row.dashed} />
            )}
            {text.lines.length > 0 && (
              <rect
                x={text.x - 4}
                y={text.y}
                width={text.w + 8}
                height={text.h}
                className="fill-bg"
              />
            )}
            <Words box={text} lines={text.lines} className="fill-text" />
          </Fragment>
        );
      })}
      {of.who.map((who, i) => (
        <g key={i} data-box data-tied={tieOf(who.lines.join(" "))}>
          <rect x={who.x} y={who.y} width={who.w} height={who.h} rx="3" className="fill-text" />
          <Name
            box={who}
            lines={who.lines}
            long={who.long}
            icon={who.icon}
            className="fill-bg font-semibold"
          />
        </g>
      ))}
    </>
  );
}
