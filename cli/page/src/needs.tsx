// What waits for the user, over all tasks (`add-web-needs-you`).

import { type KeyboardEvent as Press, useEffect, useState } from "react";
import { Icon } from "./icons.tsx";
import type { Need, Store } from "./store.ts";

const ICONS: Record<Need["kind"], string> = {
  outside: "shield",
  unstarted: "warning",
  ended: "terminal",
  answer: "message",
};

function reason({ kind, task }: Need): string {
  if (kind === "outside") return `a cell is outside the rules of ${task.card!.group}`;
  if (kind === "unstarted") return task.why ?? "its agent did not start";
  if (kind === "ended") return task.made ? "its cell ended" : "its agent ended";
  return "answered";
}

/** How long ago `since` was. */
function ago(since: number): string {
  const minutes = Math.floor((Date.now() - since) / 60_000);
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${hours} h` : `${Math.floor(hours / 24)} d`;
}

export function Count({ of }: { of: number }) {
  return (
    <span className="rounded-full bg-accent px-1.5 text-[13px]/[1.4] font-semibold text-on-accent tabular-nums">
      {of}
    </span>
  );
}

/** Moves between the rows of a list by the arrow keys. */
export function arrows(e: Press) {
  const row = (e.target as HTMLElement).closest("li");
  const to = { ArrowDown: row?.nextElementSibling, ArrowUp: row?.previousElementSibling }[e.key];
  if (!to) return;
  e.preventDefault();
  to.querySelector("button")?.focus();
}

/** What is held, by what: while either is there no row changes its place. */
type Held = { pointer: boolean; focus: boolean; rows: Need[] };

export function Needs({ store }: { store: Store }) {
  const needs = store.needs();
  const [held, setHeld] = useState<Held>({ pointer: false, focus: false, rows: [] });
  const [, tick] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => tick((n) => n + 1), 30_000);
    return () => clearInterval(timer);
  }, []);
  const holds = held.pointer || held.focus;
  // What is new goes below, and what does not wait any more stays as done.
  const known = new Set(held.rows.map((n) => n.task.id));
  const added = needs.filter((n) => !known.has(n.task.id));
  const rows = holds ? [...held.rows, ...added] : needs;
  if (holds && added.length) setHeld({ ...held, rows });
  const hold = (by: Partial<Held>) => setHeld((held) => ({ ...held, rows, ...by }));
  return (
    <section
      aria-label="Needs you"
      className="flex max-h-[45%] shrink-0 flex-col border-b border-line px-1.5 py-1"
      onPointerEnter={() => hold({ pointer: true })}
      onPointerLeave={() => hold({ pointer: false })}
      onFocus={() => held.focus || hold({ focus: true })}
      onBlur={(e) => e.currentTarget.contains(e.relatedTarget) || hold({ focus: false })}
    >
      {needs.length ? (
        <h2 className="flex items-center gap-1.5 px-2 py-1 text-[13px] font-semibold">
          Needs you <Count of={needs.length} />
        </h2>
      ) : (
        <p className="px-2 py-1 text-[13px] text-muted">Nothing needs you</p>
      )}
      <ul className="overflow-y-auto empty:hidden" onKeyDown={arrows}>
        {rows.map((was, i) => {
          const need = needs.find((n) => n.task.id === was.task.id);
          const of = need ?? was;
          return (
            <li key={of.task.id}>
              <button
                className="flex min-h-9 w-full items-center gap-2 rounded px-2 text-left text-sm hover:bg-hover aria-disabled:cursor-default aria-disabled:text-muted"
                tabIndex={i ? -1 : 0}
                aria-disabled={!need}
                onClick={() => need && store.deal(need)}
              >
                <Icon name={ICONS[of.kind]} size={14} className="shrink-0 text-muted" />
                <span className="min-w-0 flex-1 py-1 compact:py-0.5 compact:leading-tight">
                  <span className="block truncate">{of.task.name}</span>
                  <span className="flex gap-1.5 text-[13px] text-muted">
                    <span className="truncate" title={need && reason(need)}>
                      {need ? reason(need) : "done"}
                    </span>
                    {need && <time className="ml-auto shrink-0">{ago(need.since)}</time>}
                  </span>
                </span>
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
