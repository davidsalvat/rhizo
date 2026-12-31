import { createContext, type ReactNode, useContext, useMemo, useRef } from "react";
import { type Block, blocks } from "./marks.ts";
import { DRAWN, tied, tieOf, tiesOf } from "./tied.ts";

/** What finds the names of what an answer draws in its words. */
const Ties = createContext<RegExp | undefined>(undefined);

/** Words of an answer, those that name a part of a drawing tied to it. */
export function Plain({ text }: { text: string }) {
  const ties = useContext(Ties);
  if (!ties) return text;
  return tied(text, ties).map((part, i) =>
    i % 2 ? (
      <span
        key={i}
        role="button"
        tabIndex={0}
        aria-description="Shows it in the drawing"
        data-word
        data-tied={tieOf(part)}
      >
        {part}
      </span>
    ) : (
      part
    ),
  );
}

/** One drawing: its own words are tied to nothing. */
export const Drawn = ({ children }: { children: ReactNode }) => (
  <Ties value={undefined}>
    <div data-drawing>{children}</div>
  </Ties>
);

/** An answer whose words and drawings point at each other: what is under the
 * pointer or has the keyboard, and what was pressed until something else is.
 * The marks are put on the elements themselves, so nothing is drawn again. */
export function Tied({
  text,
  className,
  children,
}: {
  text: string;
  className: string;
  children: ReactNode;
}) {
  const box = useRef<HTMLDivElement>(null);
  const kept = useRef<string>(undefined);
  const source = blocks(text)
    .filter((b): b is Extract<Block, { kind: "code" }> => b.kind === "code" && !b.open)
    .filter((b) => DRAWN.includes(b.of));
  const same = JSON.stringify(source.map(({ of, text }) => ({ of, text })));
  const ties = useMemo(() => tiesOf(JSON.parse(same)), [same]);

  const nameOf = (at: EventTarget) =>
    (at as Element).closest<HTMLElement>("[data-tied]")?.dataset.tied;
  const point = (name: string | undefined) => {
    if (!ties) return;
    const all = [...box.current!.querySelectorAll<HTMLElement>("[data-tied]")];
    const those = all.filter((e) => e.dataset.tied === name);
    // A part that no word names points at nothing.
    const both = those.some((e) => "word" in e.dataset);
    for (const e of all) e.toggleAttribute("data-on", both && those.includes(e));
  };
  const keep = (name: string | undefined) => {
    kept.current = name === kept.current ? undefined : name;
    point(kept.current);
  };
  return (
    <div
      ref={box}
      className={className}
      onPointerOver={(e) => e.pointerType === "mouse" && point(nameOf(e.target) ?? kept.current)}
      onPointerLeave={(e) => e.pointerType === "mouse" && point(kept.current)}
      onFocus={(e) => e.target.matches("[data-word]:focus-visible") && point(nameOf(e.target))}
      onBlur={() => point(kept.current)}
      onClick={(e) => keep(nameOf(e.target))}
      onKeyDown={(e) => {
        if (e.key === "Escape" && kept.current) keep(undefined);
        if (!(e.target as Element).matches("[data-word]") || (e.key !== "Enter" && e.key !== " "))
          return;
        e.preventDefault();
        keep(nameOf(e.target));
      }}
    >
      <Ties value={ties}>{children}</Ties>
    </div>
  );
}
