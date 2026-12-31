import { memo, type ReactNode } from "react";
import { figure, type Figure, spans } from "./figure.ts";

type Say = (text: string) => ReactNode;
type Of<T extends Figure["type"]> = { of: Extract<Figure, { type: T }>; say: Say };

/** What `text` says as a figure, or `otherwise` if it is none. `say` shows the
 * marks of its texts. */
export const Figured = memo(
  function Figured({ text, otherwise, say }: { text: string; otherwise: ReactNode; say: Say }) {
    const of = figure(text);
    if (!of) return otherwise;
    return (
      <figure className="@container wrap-anywhere">
        {of.title && <figcaption className="mb-3 font-semibold">{say(of.title)}</figcaption>}
        {of.type === "steps" && <Steps of={of} say={say} />}
        {of.type === "options" && <Options of={of} say={say} />}
        {of.type === "change" && <Change of={of} say={say} />}
        {of.type === "time" && <Time of={of} say={say} />}
        {of.type === "parts" && <Parts of={of} say={say} />}
      </figure>
    );
  },
  (a, b) => a.text === b.text,
);

function Text({ text, say }: { text: string; say: Say }) {
  return text ? <div className="text-muted">{say(text)}</div> : null;
}

/** A path from one step to the next, with what each gives at its side. */
function Steps({ of, say }: Of<"steps">) {
  return (
    <ol>
      {of.items.map((step, i) => (
        <li key={i} className="group relative flex gap-3 pb-4 last:pb-0">
          <span className="absolute top-6 bottom-0 left-3 w-px bg-edge group-last:hidden" />
          <span className="flex size-6 shrink-0 items-center justify-center rounded-full bg-accent text-[13px] font-semibold text-on-accent">
            {i + 1}
          </span>
          <div className="grow @lg:flex @lg:items-start @lg:gap-6">
            <div className="grow">
              <div className="font-semibold">{say(step.name)}</div>
              <Text text={step.text} say={say} />
            </div>
            {step.result && (
              <div className="mt-1 w-fit shrink-0 rounded-md bg-hover px-2.5 py-0.5 font-semibold @lg:mt-0 @lg:max-w-1/2">
                {say(step.result)}
              </div>
            )}
          </div>
        </li>
      ))}
    </ol>
  );
}

function Options({ of, say }: Of<"options">) {
  const why = (sign: string, name: string, all: string[], colour: string) =>
    all.map((one, i) => (
      <li key={`${sign}${i}`} className="flex gap-2">
        <span role="img" aria-label={name} className={`font-semibold ${colour}`}>
          {sign}
        </span>
        <span>{say(one)}</span>
      </li>
    ));
  return (
    <ul className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,190px),1fr))] gap-3">
      {of.items.map((option, i) => (
        <li
          key={i}
          className={`rounded-lg border px-3 py-2.5 ${option.best ? "border-accent ring-1 ring-accent" : "border-line"}`}
        >
          <div className="flex items-baseline justify-between gap-2">
            <span className="font-semibold">{say(option.name)}</span>
            {option.best && (
              <span role="img" aria-label="Best" className="shrink-0 font-semibold text-accent">
                ✓
              </span>
            )}
          </div>
          <Text text={option.text} say={say} />
          <ul className="mt-1.5 space-y-0.5">
            {why("+", "For", option.good, "text-accent")}
            {why("−", "Against", option.bad, "text-danger")}
          </ul>
        </li>
      ))}
    </ul>
  );
}

/** What it was and what it is, one line each. What stays is said once. */
function Change({ of, say }: Of<"change">) {
  return (
    <ul className="divide-y divide-line">
      {of.items.map(({ name, text, before, after }, i) => (
        <li key={i} className="py-2 first:pt-0 last:pb-0 @lg:flex @lg:gap-6">
          <div className="@lg:w-1/3 @lg:shrink-0">
            <div className="font-semibold">{say(name)}</div>
            <Text text={text} say={say} />
          </div>
          {before === after ? (
            <div className="grow text-muted">
              <span role="img" aria-label="No change">
                =
              </span>{" "}
              {say(after)}
            </div>
          ) : (
            <div className="grid grow grid-cols-[1fr_auto_1fr] gap-3">
              <div className="text-muted">
                <span className="sr-only">Before: </span>
                {before ? say(before) : "–"}
              </div>
              <span aria-hidden className="font-semibold text-accent">
                →
              </span>
              <div className="font-semibold">
                <span className="sr-only">After: </span>
                {after ? say(after) : "–"}
              </div>
            </div>
          )}
        </li>
      ))}
    </ul>
  );
}

function Time({ of, say }: Of<"time">) {
  const at = spans(of.items);
  return (
    <ul className="space-y-3">
      {of.items.map(({ name, text, from, to, when }, i) => (
        <li key={i}>
          <div className="flex flex-wrap items-baseline justify-between gap-x-4">
            <span className="font-semibold">{say(name)}</span>
            <span className="text-[13px] text-muted">{when}</span>
          </div>
          <Text text={text} say={say} />
          <svg aria-hidden className="mt-1 block h-2.5 w-full overflow-visible">
            <line x1="0" x2="100%" y1="5" y2="5" className="stroke-line" />
            {from === to ? (
              <circle cx={`${at[i]!.at}%`} cy="5" r="5" className="fill-accent" />
            ) : (
              <rect
                x={`${at[i]!.at}%`}
                // The shortest is seen too.
                width={`${Math.max(at[i]!.long, 0.6)}%`}
                height="10"
                rx="3"
                className="fill-accent"
              />
            )}
          </svg>
        </li>
      ))}
    </ul>
  );
}

function Parts({ of, say }: Of<"parts">) {
  return (
    <ul className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,190px),1fr))] gap-3 rounded-lg border border-edge p-3">
      {of.items.map((part, i) => (
        <li key={i} className="rounded-md bg-panel px-3 py-2.5">
          <div className="font-semibold">{say(part.name)}</div>
          <Text text={part.text} say={say} />
          {part.items.length > 0 && (
            <ul className="mt-2 space-y-1.5">
              {part.items.map((one, i) => (
                <li key={i} className="rounded-md border border-line bg-bg px-2.5 py-1">
                  {say(one.name)}
                  <Text text={one.text} say={say} />
                </li>
              ))}
            </ul>
          )}
        </li>
      ))}
    </ul>
  );
}
