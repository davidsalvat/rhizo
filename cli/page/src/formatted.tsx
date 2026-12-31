import { memo, type ReactNode } from "react";
import { Charted, Drawing } from "./chart.tsx";
import { Diagrammed } from "./diagram.tsx";
import { Figured } from "./figure.tsx";
import { Drawn, Formula } from "./formula.tsx";
import { Picture } from "./picture.tsx";
import * as ties from "./ties.tsx";
import { DRAWN } from "./tied.ts";
import { charted, worth } from "./worth.ts";
import { hash, Place } from "./point.tsx";
import { type Block, blocks, fewFormulas, inline, type Inline } from "./marks.ts";

/** How deep lists and quotes go, one in the other. What is deeper is shown as
 * it was written. */
const DEEP = 8;

function show(parts: Inline[]): ReactNode[] {
  return parts.map((part, i) => {
    if (typeof part === "string") return <ties.Plain key={i} text={part} />;
    if (part.kind === "strong") return <strong key={i}>{show(part.of)}</strong>;
    if (part.kind === "em") return <em key={i}>{show(part.of)}</em>;
    if (part.kind === "code")
      return (
        <code key={i} className="rounded bg-hover px-1 py-0.5 font-mono text-[0.9em]">
          {part.text}
        </code>
      );
    if (part.kind === "math") return <Formula key={i} {...part} />;
    if (part.kind === "picture") return <Picture key={i} says={part.says} path={part.path} />;
    // Nothing a cell says can be pressed. Its address is always seen, and by
    // itself: letters that go from right to left do not reorder it.
    return (
      <span key={i}>
        {show(part.of)}{" "}
        <bdi dir="ltr" className="text-muted">
          ({part.to})
        </bdi>
      </span>
    );
  });
}

const say = (text: string) => show(inline(text));

/** One paragraph, within a line of something else. */
export function Short({ text }: { text: string }) {
  return say(text);
}

const CODE =
  "overflow-x-auto rounded-md bg-panel px-3 py-2 font-mono text-[13px]/[1.5] font-normal text-text";

/** What a model thought: as it was written, but for its code. */
export const Thoughts = memo(function Thoughts({ text }: { text: string }) {
  return (
    <div className="space-y-1 wrap-anywhere whitespace-pre-wrap">
      {blocks(text).map((block, i) =>
        block.kind === "code" ? (
          <pre key={i} className={CODE}>
            {block.text}
          </pre>
        ) : (
          <p key={i}>{block.source}</p>
        ),
      )}
    </div>
  );
});

/** `place` tells the part from all others of an answer. */
type Shown = { block: Block; deep: number; going: boolean; place: string };

function Part({ block, deep, going, place }: Shown) {
  switch (block.kind) {
    case "text":
      return <p className="whitespace-pre-wrap">{show(inline(block.text))}</p>;
    case "heading":
      return (
        <h3 className={`font-semibold ${block.level < 3 ? "pt-3 text-lg" : "pt-1"}`}>
          {show(inline(block.text))}
        </h3>
      );
    case "code": {
      const code = <pre className={CODE}>{block.text}</pre>;
      if (!DRAWN.includes(block.of)) return code;
      if (block.open && going) return <Drawing />;
      const unread = (
        <details className="text-sm text-muted">
          <summary className="cursor-pointer hover:text-text">
            A drawing that the page could not read
          </summary>
          <div className="mt-1">{code}</div>
        </details>
      );
      return (
        <ties.Drawn>
          {block.of === "chart" && <Charted text={block.text} otherwise={unread} />}
          {block.of === "figure" && <Figured text={block.text} otherwise={unread} say={say} />}
          {block.of === "mermaid" && <Diagrammed text={block.text} otherwise={code} />}
        </ties.Drawn>
      );
    }
    case "math":
      return <Formula tex={block.tex} display source={block.source} />;
    case "rule":
      return <hr className="border-line" />;
    case "quote":
      return (
        <blockquote className="border-l-2 border-line pl-3 text-muted">
          <Formatted text={block.text} deep={deep + 1} within={place} />
        </blockquote>
      );
    case "list": {
      const { first, items } = block;
      const List = first === undefined ? "ul" : "ol";
      return (
        <List
          start={first}
          className={`space-y-1 pl-6 marker:text-accent ${first === undefined ? "list-disc" : "list-decimal"}`}
        >
          {items.map((item, i) => (
            // They are only added to.
            <li key={i}>
              <Formatted text={item} deep={deep + 1} within={`${place} ${i}`} />
            </li>
          ))}
        </List>
      );
    }
    case "table": {
      const [head, ...rows] = block.rows;
      const cell = "border-b border-line py-1.5 pr-5 text-left align-top whitespace-pre-line";
      return (
        <div className="overflow-x-auto">
          <table>
            <thead>
              <tr>
                {head!.map((text, i) => (
                  <th key={i} className={`${cell} font-semibold`}>
                    {show(inline(text))}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.map((row, i) => (
                <tr key={i} className="last:*:border-0">
                  {row.slice(0, head!.length).map((text, i) => (
                    <td key={i} className={cell}>
                      {show(inline(text))}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    }
  }
}

/** Read and drawn again only when its own text changes, not at each line that
 * an answer grows by. */
const Same = memo(
  Part,
  (a, b) =>
    a.block.source === b.block.source &&
    a.deep === b.deep &&
    a.going === b.going &&
    a.place === b.place,
);

/** A model's text with its marks shown: elements of the page's own and text,
 * whatever it says. More of it comes while it is `going`. */
export const Formatted = memo(function Formatted({
  text,
  deep = 0,
  going = false,
  within = "",
}: {
  text: string;
  deep?: number;
  /** The place it is in, if it is of a part of another. */
  within?: string;
  going?: boolean;
}) {
  if (deep > DEEP) return <p className="whitespace-pre-wrap">{text}</p>;
  const all = worth(charted(blocks(text), going));
  const had = new Map<string, number>();
  const parts = all.map((block, i) => {
    // One that was written twice is at two places.
    const again = had.get(block.source) ?? 0;
    had.set(block.source, again + 1);
    const place = hash(`${within} ${again}\n${block.source}`);
    return (
      <Place key={i} place={place}>
        <Same block={block} deep={deep} going={going && i === all.length - 1} place={place} />
      </Place>
    );
  });
  if (deep) return <div className="space-y-1 wrap-anywhere">{parts}</div>;
  return (
    <Drawn value={fewFormulas(text)}>
      <ties.Tied blocks={all} className="space-y-3 wrap-anywhere compact:space-y-2">
        {parts}
      </ties.Tied>
    </Drawn>
  );
});
