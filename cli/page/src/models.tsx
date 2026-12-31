// The models there are, and the one of a new task (design D3 to D5 of
// `add-web-models`).

import { type KeyboardEvent as Press, useEffect, useRef, useState } from "react";
import type { Model, Models } from "./server.ts";
import type { Store } from "./store.ts";
import type { Task } from "./server.ts";

/** How often the open list is asked for, in milliseconds. */
const EACH = 5000;
/** Less context than this is short for an agent with tools: our figure. */
const SHORT = 16384;

/** Bytes as Ollama writes them. */
function bytes(n: number): string {
  return n < 1e9 ? `${Math.round(n / 1e6)} MB` : `${(n / 1e9).toFixed(1)} GB`;
}

/** Until when a model is loaded, if it is soon. */
function until(time: string): string {
  const left = Date.parse(time) - Date.now();
  if (!(left > 0 && left < 864e5)) return "";
  const at = new Date(time).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  return `, until ${at}`;
}

/** Where a loaded model is. */
function where({ size, card }: { size: number; card: number }): string {
  if (card === 0) return "on the processor";
  if (card >= size) return "all on the graphics card";
  return `${Math.max(1, Math.floor((100 * card) / size))} % on the graphics card`;
}

function fits(model: Model, others: Model[]): string {
  // Only what is on the card is in the way.
  const names = others.filter((m) => m.loaded?.card).map((m) => m.name);
  const beside = names.length
    ? `will not fit beside ${names.join(" and ")}: they would take turns, each waiting for the other`
    : "will not fit in what is free now";
  return {
    yes: "should fit",
    beside,
    larger: "larger than the card: part would run on the processor, slowly",
    unknown: "whether it fits is not known",
  }[model.fits];
}

const isShort = ({ loaded }: Model) => !!loaded?.context && loaded.context < SHORT;

const named = (models: Models | undefined, name: string) =>
  models?.models.find((m) => m.name === name || m.name === `${name}:latest`);

/** What is known of a model, in the order one asks. */
function known(model: Model, models: Models): string[] {
  const { size, parameters, quantization, hosted, tools, loaded } = model;
  if (hosted) return ["does not run on this computer: it cannot be chosen yet"];
  if (models.kind === "names") return [];
  return [
    [size !== null && bytes(size), parameters, quantization].filter(Boolean).join(" · "),
    loaded
      ? `loaded: ${bytes(loaded.size)}, ${where(loaded)}${until(loaded.until)}`
      : fits(
          model,
          models.models.filter((m) => m !== model),
        ),
    loaded?.context ? `${loaded.context.toLocaleString("en")} tokens of context` : "",
    tools === false ? "does not call tools, which most agents need" : "",
  ].filter(Boolean);
}

const HOW =
  "To give a model more context in Ollama, use the slider in its settings, or set OLLAMA_CONTEXT_LENGTH=16384 where it is started. It takes more memory.";

function arrows(e: Press) {
  const by = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (!by) return;
  e.preventDefault();
  const rows = [...e.currentTarget.querySelectorAll<HTMLElement>("button:enabled")];
  rows[rows.indexOf(e.target as HTMLElement) + by]?.focus();
}

function List({ store, models, over }: { store: Store; models: Models; over: () => void }) {
  const now = store.model ?? models.given;
  const chosen = named(models, now);
  // The one of the arguments may not be in what the server says.
  const given: Model[] = named(models, models.given)
    ? []
    : [
        {
          name: models.given,
          size: null,
          parameters: "",
          quantization: "",
          hosted: false,
          tools: null,
          fits: "unknown",
          loaded: null,
        },
      ];
  const all = [...given, ...models.models];
  const stop = all.find((m) => m === chosen) ?? all[0];
  if (models.kind === "none")
    return (
      <p>
        The model server does not answer. A new task asks it for{" "}
        <strong className="wrap-anywhere">{now}</strong>.
      </p>
    );
  return (
    <>
      <ul onKeyDown={arrows}>
        {all.map((model) => (
          <li key={model.name}>
            <button
              className="w-full cursor-pointer rounded-md px-2.5 py-1.5 text-left hover:bg-hover disabled:cursor-default disabled:text-muted disabled:hover:bg-panel compact:px-2 compact:py-1"
              aria-pressed={model === chosen || model.name === now}
              disabled={model.hosted}
              tabIndex={model === stop ? 0 : -1}
              autoFocus={model === stop}
              onClick={() => {
                store.setModel(model === named(models, models.given) ? undefined : model.name);
                over();
              }}
            >
              <span className="flex items-baseline gap-2">
                <span className="min-w-0 flex-1 font-medium wrap-anywhere">{model.name}</span>
                {(model === chosen || model.name === now) && (
                  <span className="shrink-0 text-[13px] font-medium text-accent">chosen</span>
                )}
              </span>
              {(model === given[0] ? ["the server does not list it"] : known(model, models)).map(
                (line) => (
                  <span key={line} className="block text-[13px] wrap-anywhere text-muted">
                    {line}
                  </span>
                ),
              )}
            </button>
          </li>
        ))}
      </ul>
      <div className="mt-1.5 space-y-1 px-2.5 text-[13px] text-muted compact:px-2">
        {models.cut && <p>The server has more: these are the first {models.models.length}.</p>}
        {models.kind === "names" ? (
          <p>This server does not say what is loaded nor its size.</p>
        ) : (
          <p>Whether a model fits is an estimate, and it can be chosen all the same.</p>
        )}
        {models.models.some(isShort) && <p>{HOW}</p>}
      </div>
    </>
  );
}

/** The model of a new task, and the list to choose another from. */
export function Choose({ store }: { store: Store }) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const { models } = store;
  useEffect(() => {
    void store.askModels();
    if (!open) return;
    const timer = setInterval(() => void store.askModels(), EACH);
    return () => clearInterval(timer);
  }, [store, open]);
  // Not known yet, or this browser may not choose.
  if (!models) return <div className="mb-1.5 h-7.5" />;
  const over = () => {
    setOpen(false);
    // The list goes away with what had the focus.
    button.current?.focus();
  };
  return (
    <div className="mb-1.5" onKeyDown={(e) => e.key === "Escape" && over()}>
      <button
        ref={button}
        type="button"
        className="button flex max-w-full items-center gap-1.5 text-muted hover:text-text"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <svg
          className="size-3.5 shrink-0"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.5"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M4.5 4.5h7v7h-7zM6.5 4.5v-2M9.5 4.5v-2M6.5 13.5v-2M9.5 13.5v-2M4.5 6.5h-2M4.5 9.5h-2M13.5 6.5h-2M13.5 9.5h-2" />
        </svg>
        <span className="sr-only">Model: </span>
        <span className="truncate">{store.model ?? models.given}</span>
      </button>
      {open && (
        <div
          className="mt-1.5 max-h-[50dvh] overflow-y-auto rounded-xl border border-line bg-panel p-1.5 text-sm compact:rounded-lg"
          role="group"
          aria-label="Models"
        >
          <List store={store} models={models} over={over} />
        </div>
      )}
    </div>
  );
}

/** Says that the model of a task was loaded with little context. */
export function Little({ store, task }: { store: Store; task: Task }) {
  const { model, state, bare } = task;
  // What a question loads is known once it is answered.
  useEffect(() => {
    if (model && !bare && state === "idle") void store.askModels();
  }, [store, model, bare, state]);
  const its = model && !bare ? named(store.models, model) : undefined;
  if (!its || !isShort(its)) return null;
  return (
    <details className="px-6 pb-2 text-sm text-muted max-md:px-4 compact:px-4 compact:pb-1">
      <summary className="cursor-pointer wrap-anywhere">
        {its.name} has {its.loaded!.context!.toLocaleString("en")} tokens of context: short for an
        agent
      </summary>
      It may lose what was said first. {HOW}
    </details>
  );
}
