import { type ReactNode, useEffect, useRef, useState } from "react";
import { begins, type Stage, stageAt } from "./play.ts";

/** A drawing that moves: once by itself when it is first seen, and then by its
 * buttons, a step at a time or on its own. `children` draws a moment of it;
 * the stage is none before it moved and, if it `rests`, once it ended. Whoever
 * asked their system for less motion gets the steps without the way between. */
export function Played({
  stages,
  rests,
  children,
}: {
  stages: Stage[];
  rests?: boolean;
  children: (stage: number | undefined, part: number) => ReactNode;
}) {
  const all = begins(stages);
  const end = all.at(-1)!;
  const box = useRef<HTMLDivElement>(null);
  const [at, setAt] = useState<number>();
  /** Until when it moves, if it does. */
  const [until, setUntil] = useState<number>();
  const still = useRef(false);

  useEffect(() => {
    still.current = matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (still.current) return;
    const watch = new IntersectionObserver(
      ([seen]) => {
        if (!seen!.isIntersecting) return;
        watch.disconnect();
        setAt((at) => at ?? 0);
        setUntil((until) => until ?? end);
      },
      { threshold: 0.8 },
    );
    watch.observe(box.current!);
    return () => watch.disconnect();
  }, [end]);

  useEffect(() => {
    if (until === undefined) return;
    let last: number | undefined;
    let frame = requestAnimationFrame(function next(now) {
      // A page that was away does not jump.
      const gone = last === undefined ? 0 : Math.min(now - last, 100);
      last = now;
      setAt((at) => Math.min((at ?? 0) + gone, until));
      frame = requestAnimationFrame(next);
    });
    return () => cancelAnimationFrame(frame);
  }, [until]);
  const moves = until !== undefined && (at ?? 0) < until;
  useEffect(() => {
    if (until !== undefined && !moves) setUntil(undefined);
  }, [until, moves]);

  const over = at === end;
  const { stage, part } = stageAt(stages, at ?? 0);
  const shown = at === undefined || (over && rests) ? undefined : stage;
  /** Goes to a stage and stays there. */
  const step = (to: number) => {
    const there = all[to]! + stages[to]!.move;
    // Back is where it was, not all the way again.
    const goes = to > stage && !still.current;
    setAt(goes ? all[to] : there);
    setUntil(goes ? there : undefined);
  };
  const button =
    "min-w-8 cursor-pointer rounded px-2 py-1 text-muted hover:bg-hover hover:text-text disabled:cursor-default disabled:opacity-40 disabled:hover:bg-transparent";
  return (
    <div ref={box}>
      {children(shown, still.current ? 1 : part)}
      <div className="mt-2 flex items-center justify-center gap-1 text-[13px]">
        <button
          type="button"
          aria-label="Step back"
          disabled={!stage || at === undefined}
          onClick={() => step(stage - 1)}
          className={button}
        >
          ‹
        </button>
        <button
          type="button"
          aria-label={moves ? "Pause" : over ? "Play again" : "Play"}
          onClick={() => {
            if (over) setAt(0);
            setUntil(moves ? undefined : end);
          }}
          className={button}
        >
          {moves ? "❚❚" : over ? "↻" : "▶"}
        </button>
        <button
          type="button"
          aria-label="Step on"
          disabled={at !== undefined && stage === stages.length - 1}
          onClick={() => step(at === undefined ? 0 : stage + 1)}
          className={button}
        >
          ›
        </button>
        <span className="min-w-10 text-right text-muted tabular-nums">
          {shown === undefined ? "" : `${stage + 1} / `}
          {stages.length}
        </span>
      </div>
    </div>
  );
}
