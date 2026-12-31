import { memo, useId, useLayoutEffect, useRef, useState } from "react";
import { Formatted } from "./formatted.tsx";
import { Album } from "./picture.tsx";
import { headed, type Slides, slidesOf, undrawn } from "./slides.ts";

/** How one reads an answer in slides: one at a time, one under another, or
 * only their text. */
const WAYS = { slides: "Slides", all: "All", text: "Text" };
type Way = keyof typeof WAYS;

const KEPT = "reading";
const kept = (): Way => {
  const way = localStorage.getItem(KEPT) ?? "";
  return way in WAYS ? (way as Way) : "slides";
};

/** `within` tells it from what else an answer says. */
type Said = { text: string; going: boolean; within: string };

/** What an agent says, in slides if it wrote it so. More of it comes while it
 * is `going`. */
export const Slided = memo(function Slided({ text, going, within }: Said) {
  const slides = slidesOf(text, going);
  return (
    <Album>
      {slides ? (
        <Shown of={slides} going={going} within={within} />
      ) : (
        <Formatted text={headed(text)} going={going} within={within} />
      )}
    </Album>
  );
});

function Shown({
  of: { before, slides },
  going,
  within,
}: {
  of: Slides;
  going: boolean;
  within: string;
}) {
  const [way, setWay] = useState(kept);
  const last = slides.length - 1;
  return (
    <div className="space-y-3 compact:space-y-2">
      {before && <Formatted text={before} within={within} />}
      <div className="flex justify-end">
        <div role="group" aria-label="How to read it" className="flex rounded-md bg-hover p-0.5">
          {(Object.keys(WAYS) as Way[]).map((one) => (
            <button
              key={one}
              type="button"
              aria-pressed={one === way}
              onClick={() => {
                localStorage.setItem(KEPT, one);
                setWay(one);
              }}
              className={`cursor-pointer rounded px-2.5 py-0.5 text-[13px] ${one === way ? "bg-bg font-semibold" : "text-muted hover:text-text"}`}
            >
              {WAYS[one]}
            </button>
          ))}
        </div>
      </div>
      {way === "slides" ? (
        <OneByOne slides={slides} going={going} within={within} />
      ) : (
        slides.map(({ name, text }, i) => (
          <section key={i} className="space-y-2">
            <h3 className="pt-1 font-semibold">{name}</h3>
            <Formatted
              text={way === "text" ? undrawn(text) : text}
              going={going && i === last && way === "all"}
              within={`${within} slide ${i}`}
            />
          </section>
        ))
      )}
    </div>
  );
}

/** The slides, one seen and the names of all of them a press away. No other
 * comes by itself. */
function OneByOne({
  slides,
  going,
  within,
}: {
  slides: Slides["slides"];
  going: boolean;
  within: string;
}) {
  const [at, setAt] = useState(0);
  const id = useId();
  const box = useRef<HTMLDivElement>(null);
  const names = useRef<HTMLDivElement>(null);
  /** As high as the highest seen, so what is below stays where it is. */
  const [high, setHigh] = useState(0);
  const go = (to: number) => {
    setHigh(Math.max(high, box.current!.offsetHeight));
    setAt(to);
  };
  useLayoutEffect(() => {
    const [row, name] = [names.current!, names.current!.children[at] as HTMLElement];
    if (name.offsetLeft < row.scrollLeft) row.scrollLeft = name.offsetLeft;
    const end = name.offsetLeft + name.offsetWidth - row.clientWidth;
    if (end > row.scrollLeft) row.scrollLeft = end;
  }, [at]);
  const button =
    "min-w-0 cursor-pointer truncate rounded px-2 py-1 text-muted hover:bg-hover hover:text-text disabled:invisible";
  return (
    <div>
      <div
        ref={names}
        role="tablist"
        className="relative flex gap-1 overflow-x-auto overflow-y-hidden border-b border-line text-[13px] [scrollbar-width:none]"
        onKeyDown={(e) => {
          const to = {
            ArrowLeft: at - 1,
            ArrowRight: at + 1,
            Home: 0,
            End: slides.length - 1,
          }[e.key];
          if (to === undefined || !slides[to]) return;
          e.preventDefault();
          go(to);
          (names.current!.children[to] as HTMLElement).focus();
        }}
      >
        {slides.map(({ name }, i) => (
          <button
            key={i}
            type="button"
            role="tab"
            id={`${id}n${i}`}
            aria-controls={`${id}s${i}`}
            aria-selected={i === at}
            tabIndex={i === at ? 0 : -1}
            title={name}
            onClick={() => go(i)}
            className={`cursor-pointer truncate border-b-2 px-2.5 py-1.5 ${i === at ? "shrink-0 border-accent font-semibold" : "min-w-16 border-line text-muted hover:text-text"}`}
          >
            {i + 1} {name}
          </button>
        ))}
      </div>
      <div ref={box} className="py-4" style={{ minHeight: high || undefined }}>
        {slides.map(({ text }, i) => (
          <div
            key={i}
            role="tabpanel"
            id={`${id}s${i}`}
            aria-labelledby={`${id}n${i}`}
            hidden={i !== at}
          >
            <Formatted
              text={text}
              going={going && i === slides.length - 1}
              within={`${within} slide ${i}`}
            />
          </div>
        ))}
      </div>
      <div className="grid grid-cols-[1fr_auto_1fr] items-center gap-3 text-[13px]">
        <button
          type="button"
          disabled={!at}
          onClick={() => go(at - 1)}
          className={`${button} justify-self-end`}
        >
          ‹ {slides[at - 1]?.name}
        </button>
        <span className="text-muted tabular-nums">
          {at + 1} / {slides.length}
        </span>
        <button
          type="button"
          disabled={at === slides.length - 1}
          onClick={() => go(at + 1)}
          className={`${button} justify-self-start`}
        >
          {slides[at + 1]?.name} ›
        </button>
      </div>
    </div>
  );
}
