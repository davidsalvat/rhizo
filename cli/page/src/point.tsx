// Asking about what one points at in an answer, and the places its explanations
// go to (design D10 of `fit-answers-to-the-reader`).

import { createContext, type ReactNode, type RefObject, useContext } from "react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { Store } from "./store.ts";

/** What stands under the paragraph at `place` of the answer one is in. */
export const Under = createContext<((place: string) => ReactNode) | undefined>(undefined);

/** A short name for `text`, the same each time. */
export function hash(text: string): string {
  let hash = 0x811c9dc5;
  for (let i = 0; i < text.length; i++)
    hash = Math.imul(hash ^ text.charCodeAt(i), 0x01000193) >>> 0;
  return hash.toString(36);
}

/** The paragraph at `place`, and what was explained of it. */
export function Place({ place, children }: { place: string; children: ReactNode }) {
  const under = useContext(Under);
  if (!under) return children;
  return (
    <>
      <div data-place={place}>{children}</div>
      {under(place)}
    </>
  );
}

/** What is pointed at: the words with what is around them, in the answer that
 * ends at line `n`, and the paragraph they end in. */
export type Pointed = { n: number; at: string; words: string; around: string };

/** Most letters that go with the words, to know what they are of. */
const AROUND = 900;

/** The text of `range` that is in `element`. */
function within(range: Range, element: Element): string {
  const part = document.createRange();
  part.selectNodeContents(element);
  if (range.compareBoundaryPoints(Range.START_TO_START, part) > 0)
    part.setStart(range.startContainer, range.startOffset);
  if (range.compareBoundaryPoints(Range.END_TO_END, part) < 0)
    part.setEnd(range.endContainer, range.endOffset);
  return part.toString().trim();
}

/** What is selected, if it is of one answer that can be asked about. */
export function selected(selection: Selection | null): Pointed | undefined {
  const words = selection?.toString().trim();
  if (!selection?.rangeCount || !words) return undefined;
  const range = selection.getRangeAt(0);
  const first = range.startContainer;
  const answer = (first instanceof Element ? first : first.parentElement)?.closest("[data-answer]");
  const n = Number(answer?.getAttribute("data-asks"));
  if (!answer || !n || within(range, answer) !== range.toString().trim()) return undefined;
  const has = [...answer.querySelectorAll<HTMLElement>("[data-place]")].filter(
    (e) =>
      e.closest("[data-answer]") === answer && range.intersectsNode(e) && within(range, e) !== "",
  );
  // A list has its items in it: only those are meant.
  const parts = has.filter((e) => !has.some((o) => o !== e && e.contains(o)));
  const last = parts.at(-1);
  if (!last) return undefined;
  const text = parts.map((e) => e.innerText.trim()).join("\n");
  const from = Math.max(0, text.indexOf(words) - (AROUND - Math.min(words.length, AROUND)) / 2);
  return { n, at: last.dataset.place!, words, around: text.slice(from, from + AROUND) };
}

/** Where the box of a selection is, in the element it stands in. */
type Spot = { of: Pointed; left: number; top: number };

/** As wide as the box is, and as high with its margin. */
const [WIDE, HIGH] = [296, 48];
/** What a system shows at a selection on a touch screen, at most. */
const MENU = 64;

/** How long a selection stands still before something is offered, in
 * milliseconds. */
const STILL = 200;

/** Holds the paragraph that is explained where it is in `inside`, whatever
 * comes under it: the conversation grows from its end, which would push it up. */
export function useHold(inside: RefObject<HTMLDivElement | null>, working: boolean) {
  const held = useRef<{ of: Element; top: number; begun: boolean }>(undefined);
  useLayoutEffect(() => {
    const hold = held.current;
    if (!hold) return;
    inside.current!.parentElement!.scrollTop += hold.of.getBoundingClientRect().top - hold.top;
    if (hold.begun && !working) held.current = undefined;
    hold.begun ||= working;
  });
  useEffect(() => {
    const log = inside.current?.parentElement;
    const scrolls = () => {
      if (held.current) held.current.top = held.current.of.getBoundingClientRect().top;
    };
    log?.addEventListener("scroll", scrolls);
    return () => log?.removeEventListener("scroll", scrolls);
  });
  return (place?: string) => {
    const of = place && inside.current!.querySelector(`[data-place="${place}"]`);
    const top = of ? of.getBoundingClientRect().top : 0;
    held.current = of ? { of, top, begun: false } : undefined;
  };
}

/** A small box beside what is selected in `inside`, to have it explained by a
 * copy of the agent of task `id`. */
export function Ask({
  id,
  inside,
  hold,
  store,
}: {
  id: number;
  inside: RefObject<HTMLDivElement | null>;
  hold: (place?: string) => void;
  store: Store;
}) {
  const [spot, setSpot] = useState<Spot>();
  const [failed, setFailed] = useState<string>();
  const [busy, setBusy] = useState(false);
  const box = useRef<HTMLFormElement>(null);
  useEffect(() => {
    let timer: Timer | undefined;
    let down = false;
    const look = () => {
      const view = inside.current;
      // What is written in the box takes the selection away.
      if (!view || down || box.current?.contains(document.activeElement)) return;
      const selection = getSelection();
      const of = view.contains(selection?.anchorNode ?? null) ? selected(selection) : undefined;
      setFailed(undefined);
      if (!of) return setSpot(undefined);
      const lines = [...selection!.getRangeAt(0).getClientRects()].filter((r) => r.width);
      const [all, first, last] = [view.getBoundingClientRect(), lines[0], lines.at(-1)];
      if (!first || !last) return setSpot(undefined);
      const touch = matchMedia("(pointer: coarse)").matches;
      const log = view.parentElement!.getBoundingClientRect();
      const above = first.top - HIGH - (touch ? MENU : 0);
      const below = last.bottom + 8 + (touch ? MENU / 2 : 0);
      const up = touch ? above > log.top : below + HIGH > log.bottom && above > log.top;
      setSpot({
        of,
        left: Math.max(8, Math.min(last.left - all.left, all.width - WIDE - 8)),
        top: (up ? above : below) - all.top,
      });
    };
    const soon = () => {
      clearTimeout(timer);
      timer = setTimeout(look, STILL);
    };
    const press = (e: PointerEvent) => {
      down = e.type === "pointerdown";
      if (!down) soon();
    };
    const key = (e: KeyboardEvent) => {
      const at = box.current;
      if (!at || e.isComposing) return;
      if (e.key === "Escape") {
        e.stopPropagation();
        setSpot(undefined);
      } else if (e.key === "Tab" && !e.shiftKey && !at.contains(document.activeElement)) {
        e.preventDefault();
        at.querySelector("input")!.focus();
      }
    };
    const presses = ["pointerdown", "pointerup", "pointercancel"] as const;
    document.addEventListener("selectionchange", soon);
    for (const on of presses) document.addEventListener(on, press);
    document.addEventListener("keydown", key, true);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("selectionchange", soon);
      for (const on of presses) document.removeEventListener(on, press);
      document.removeEventListener("keydown", key, true);
    };
  }, [inside]);
  if (!spot) return null;
  return (
    <form
      ref={box}
      aria-label="About what is selected"
      style={{ left: spot.left, top: spot.top, width: WIDE }}
      className="absolute z-10 rounded-lg border border-edge bg-bg p-1 text-sm"
      onBlur={(e) => e.currentTarget.contains(e.relatedTarget) || busy || setSpot(undefined)}
      onSubmit={async (e) => {
        e.preventDefault();
        const question = String(new FormData(e.currentTarget).get("question")).trim();
        setBusy(true);
        hold(spot.of.at);
        setFailed(undefined);
        const why = await store.explainPointed(id, spot.of, question);
        setBusy(false);
        setFailed(why);
        if (why === undefined) setSpot(undefined);
        else hold();
      }}
    >
      <div className="flex gap-1">
        <button className="button bg-accent text-on-accent hover:bg-accent" disabled={busy}>
          Explain
        </button>
        <input
          name="question"
          aria-label="A question about it"
          placeholder="or ask about it"
          autoComplete="off"
          maxLength={300}
          readOnly={busy}
          className="min-w-0 flex-1 rounded bg-bg px-2 text-text placeholder:text-muted"
        />
      </div>
      {failed && (
        <p role="status" className="px-1.5 pt-1 wrap-anywhere">
          Not explained: {failed}.
        </p>
      )}
    </form>
  );
}
