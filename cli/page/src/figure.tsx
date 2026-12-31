import { memo, type ReactNode, useRef, useState } from "react";
import { figure, type Figure, type Item, spans } from "./figure.ts";
import { Icon } from "./icons.tsx";
import { holdOf, tilesAt } from "./play.ts";
import { Played } from "./player.tsx";
import { tieOf } from "./tied.ts";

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
        {of.type === "guide" && <Guide of={of} say={say} />}
        {of.type === "options" && <Options of={of} say={say} />}
        {of.type === "change" && <Change of={of} say={say} />}
        {of.type === "time" && <Time of={of} say={say} />}
        {of.type === "parts" && <Parts of={of} say={say} />}
        {of.type === "play" && <Play of={of} say={say} />}
      </figure>
    );
  },
  (a, b) => a.text === b.text,
);

function Text({ text, say }: { text: string; say: Say }) {
  return text ? <div className="text-muted">{say(text)}</div> : null;
}

/** A name after its icon, if it has one. */
function Name({ of, say }: { of: Item; say: Say }) {
  if (!of.icon) return say(of.name);
  return (
    <span className="inline-flex items-center gap-1.5">
      <Icon name={of.icon} size={16} className="shrink-0" />
      <span>{say(of.name)}</span>
    </span>
  );
}

/** The line from the number of a step to that of the next. */
const Line = () => (
  <span className="absolute top-7 bottom-1 left-3 w-px bg-line group-last:hidden" />
);

/** What was done, step by step, with what each gave at its side. The eye is
 * led to what the last gave. */
function Steps({ of, say }: Of<"steps">) {
  return (
    <ol>
      {of.items.map((step, i) => (
        <li
          key={i}
          data-tied={tieOf(step.name)}
          className="group relative flex gap-3 pb-4 last:pb-0"
        >
          <Line />
          <span className="flex size-6 shrink-0 items-center justify-center rounded border border-line text-[13px] text-muted">
            {i + 1}
          </span>
          <div className="grow @lg:flex @lg:items-start @lg:gap-6">
            <div className="grow">
              <div className="font-medium">
                <Name of={step} say={say} />
              </div>
              <Text text={step.text} say={say} />
            </div>
            {step.result && (
              <div
                className={`mt-1 w-fit shrink-0 rounded px-2.5 py-0.5 font-semibold @lg:mt-0 @lg:max-w-1/2 ${i === of.items.length - 1 ? "bg-accent text-on-accent" : "bg-hover"}`}
              >
                {say(step.result)}
              </div>
            )}
          </div>
        </li>
      ))}
    </ol>
  );
}

/** What the user is to do: the step they are at stands out, what is to be
 * written is there to copy, and a press on a number says it is done. */
function Guide({ of, say }: Of<"guide">) {
  const [done, setDone] = useState(0);
  return (
    <ol>
      {of.items.map((step, i) => {
        const now = i === done;
        const number = now
          ? "border-accent bg-accent text-on-accent"
          : i < done
            ? "border-line text-accent"
            : "border-edge text-muted";
        return (
          <li
            key={i}
            data-tied={tieOf(step.name)}
            aria-current={now ? "step" : undefined}
            className="group relative flex gap-3 pb-4 last:pb-0"
          >
            <Line />
            <button
              type="button"
              aria-label={`Step ${i + 1} done`}
              aria-pressed={i < done}
              onClick={() => setDone(i < done ? i : i + 1)}
              className={`flex size-6 shrink-0 cursor-pointer items-center justify-center rounded border text-[13px] font-semibold hover:border-accent ${number}`}
            >
              {i < done ? "✓" : i + 1}
            </button>
            <div className="min-w-0 grow">
              <div className={now ? "font-semibold" : "text-muted"}>
                <Name of={step} say={say} />
              </div>
              <Text text={step.text} say={say} />
              {step.run && <Run text={step.run} now={now} />}
              {step.check && (
                <div className={`mt-1.5 flex gap-2 ${now ? "" : "text-muted"}`}>
                  <span
                    role="img"
                    aria-label="It went well if"
                    className={now ? "text-accent" : ""}
                  >
                    ✓
                  </span>
                  <span>{say(step.check)}</span>
                </div>
              )}
            </div>
          </li>
        );
      })}
    </ol>
  );
}

/** What is copied is what is shown, to the letter. */
function Run({ text, now }: { text: string; now: boolean }) {
  const shown = useRef<HTMLPreElement>(null);
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    } catch {
      // The browser does not let it: it is chosen, ready for the keys.
      getSelection()?.selectAllChildren(shown.current!);
    }
  };
  return (
    <div
      className={`mt-1.5 flex items-start gap-2 rounded border bg-panel ${now ? "border-edge" : "border-line text-muted"}`}
    >
      <pre ref={shown} className="min-w-0 grow overflow-x-auto px-3 py-2 font-mono text-[13px]">
        {text}
      </pre>
      <button
        type="button"
        onClick={() => void copy()}
        className={`shrink-0 cursor-pointer px-3 py-2 text-[13px] font-semibold hover:underline ${now ? "text-accent" : "text-muted"}`}
      >
        {copied ? "Copied" : "Copy"}
      </button>
    </div>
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
          data-tied={tieOf(option.name)}
          className={`rounded border px-3 py-2.5 ${option.best ? "border-accent ring-1 ring-accent" : "border-line"}`}
        >
          <div className="flex items-baseline justify-between gap-2">
            <span className="font-semibold">
              <Name of={option} say={say} />
            </span>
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
      {of.items.map(({ before, after, ...item }, i) => (
        <li
          key={i}
          data-tied={tieOf(item.name)}
          className="py-2 first:pt-0 last:pb-0 @lg:flex @lg:gap-6"
        >
          <div className="@lg:w-1/3 @lg:shrink-0">
            <div className="font-semibold">
              <Name of={item} say={say} />
            </div>
            <Text text={item.text} say={say} />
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
      {of.items.map(({ from, to, when, ...item }, i) => (
        <li key={i} data-tied={tieOf(item.name)}>
          <div className="flex flex-wrap items-baseline justify-between gap-x-4">
            <span className="font-semibold">
              <Name of={item} say={say} />
            </span>
            <span className="text-[13px] text-muted">{when}</span>
          </div>
          <Text text={item.text} say={say} />
          <svg aria-hidden className="mt-1 block h-2.5 w-full overflow-visible">
            <line x1="0" x2="100%" y1="5" y2="5" className="stroke-line" />
            {from === to ? (
              <circle
                cx={`${at[i]!.at}%`}
                cy="5"
                r="5"
                // Whole at both ends.
                transform={`translate(${5 - at[i]!.at / 10} 0)`}
                className="fill-accent"
              />
            ) : (
              <rect
                x={`${at[i]!.at}%`}
                // The shortest is seen too.
                width={`${Math.max(at[i]!.long, 0.6)}%`}
                height="10"
                rx="1"
                className="fill-accent"
              />
            )}
          </svg>
        </li>
      ))}
    </ul>
  );
}

/** How things go from place to place, one moment after another. */
function Play({ of: { items }, say }: Of<"play">) {
  const stages = items.map(({ text }, i) => ({ move: i ? 900 : 0, hold: holdOf(text) }));
  const tiles = items.flatMap((m) => m.rows.flatMap((r) => r.has));
  // In widths of a digit, with room for the widest letters.
  const wide = Math.max(4, ...tiles.map((t) => t.name.length * 1.15 + 2 + (t.icon ? 3 : 0)));
  const places = Math.max(1, ...items.flatMap((m) => m.rows.map((r) => r.has.length)));
  const { rows } = items[0]!;
  const titled = rows.some((r) => r.name);
  const [step, high] = [wide + 1, titled ? 94 : 84];
  const named = Math.max(0, ...rows.map((r) => r.name.length));
  return (
    <>
      <ol className="sr-only">
        {items.map((m, i) => (
          <li key={i}>
            {m.text}{" "}
            {m.rows.map((r) => `${r.name}: ${r.has.map((t) => t.name).join(", ")}`).join(". ")}
          </li>
        ))}
      </ol>
      <Played stages={stages}>
        {(stage = 0, part) => (
          <div aria-hidden>
            <div className="mb-3 grid text-center">
              {items.map(({ text }, i) => (
                <div
                  key={i}
                  className={`col-start-1 row-start-1 ${i === stage ? "" : "invisible"}`}
                >
                  {say(text)}
                </div>
              ))}
            </div>
            <div className="overflow-x-auto">
              <div
                className="relative mx-auto font-mono text-[13px]"
                style={{
                  width: `${Math.max(places * step - 1, named)}ch`,
                  height: rows.length * high,
                }}
              >
                {rows.map((row, y) => (
                  <div key={y} className="absolute inset-x-0" style={{ top: y * high }}>
                    {titled && (
                      <>
                        <div className="h-6 truncate font-sans text-muted">{row.name}</div>
                        <div className="h-14 border-b border-line" />
                      </>
                    )}
                  </div>
                ))}
                {tilesAt(items, stage, part).map((tile) => (
                  <div
                    key={tile.key}
                    data-tied={tieOf(tile.name)}
                    className={`absolute top-0 left-0 flex h-9 items-center justify-center gap-1.5 rounded border font-semibold ${tile.on ? "border-accent bg-accent text-on-accent" : "border-edge bg-panel"}`}
                    style={{
                      width: `${wide}ch`,
                      opacity: tile.seen,
                      transform: `translate(${tile.x * step}ch, ${tile.y * high + (titled ? 38 : 40)}px)`,
                    }}
                  >
                    {tile.icon && <Icon name={tile.icon} size={16} className="shrink-0" />}
                    {tile.name}
                  </div>
                ))}
              </div>
            </div>
          </div>
        )}
      </Played>
    </>
  );
}

function Parts({ of, say }: Of<"parts">) {
  return (
    <ul className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,190px),1fr))] gap-3 rounded border border-edge p-3">
      {of.items.map((part, i) => (
        <li key={i} data-tied={tieOf(part.name)} className="rounded bg-panel px-3 py-2.5">
          <div className="font-semibold">
            <Name of={part} say={say} />
          </div>
          <Text text={part.text} say={say} />
          {part.items.length > 0 && (
            <ul className="mt-2 space-y-1.5">
              {part.items.map((one, i) => (
                <li
                  key={i}
                  data-tied={tieOf(one.name)}
                  className="rounded border border-line bg-bg px-2.5 py-1"
                >
                  <Name of={one} say={say} />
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
