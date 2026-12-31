// The models there are, and the one of a new task (design D3 to D5 of
// `add-web-models`).

import { type KeyboardEvent as Press, type ReactNode, useEffect, useRef, useState } from "react";
import type { Affected, Model, Models, Task } from "./server.ts";
import type { Store } from "./store.ts";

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
function known(model: Model, models: Models, said: number): string[] {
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
    loaded?.context && said > loaded.context ? "this conversation may be longer than that" : "",
    tools === false ? "does not call tools, which most agents need" : "",
  ].filter(Boolean);
}

const HOW =
  "To give a model more context in Ollama, use the slider in its settings, or set OLLAMA_CONTEXT_LENGTH=16384 where it is started. It takes more memory.";

function arrows(e: Press) {
  const by = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (!by) return;
  e.preventDefault();
  const rows = [...e.currentTarget.querySelectorAll<HTMLElement>("[aria-pressed]:enabled")];
  rows[rows.indexOf(e.target as HTMLElement) + by]?.focus();
}

/** Takes a loaded model out of memory, after a second word if tasks use it. */
function Unload({ store, model }: { store: Store; model: Model }) {
  const [asked, setAsked] = useState<Affected | string>();
  const [busy, setBusy] = useState(false);
  const unload = async (confirm?: string) => {
    setBusy(true);
    setAsked(await store.unload(model.name, confirm));
    setBusy(false);
  };
  if (!model.loaded) return null;
  const affected = typeof asked === "object" ? asked : undefined;
  return (
    <div className="px-2.5 pb-1.5 compact:px-2 compact:pb-1" aria-live="polite">
      {affected && (
        <>
          <p>Used by these tasks, whose next question loads it again:</p>
          <ul className="my-1 list-disc pl-5">
            {affected.tasks.map(({ task, name, known }) => (
              <li key={task} className="wrap-anywhere">
                {name}
                {!known && " (perhaps: its model is not known here)"}
              </li>
            ))}
          </ul>
        </>
      )}
      <div className="flex flex-wrap gap-2">
        <button
          className={`button flex items-center gap-1.5 ${affected ? "text-danger" : "text-muted hover:text-text"}`}
          disabled={busy}
          onClick={() => void unload(affected?.confirm)}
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
            <path d="M8 3l5 6H3zM3 12.5h10" />
          </svg>
          {busy ? "Unloading" : affected ? "Unload all the same" : "Unload"}
          <span className="sr-only"> {model.name}</span>
        </button>
        {affected && (
          <button className="button" onClick={() => setAsked(undefined)}>
            Keep it
          </button>
        )}
      </div>
      {typeof asked === "string" && (
        <p className="mt-1 text-danger" role="alert">
          Not unloaded: {asked}.
        </p>
      )}
    </div>
  );
}

/** The models to choose from: `now` is the one there is, and `pick` takes
 * another, which reads some `said` tokens first. */
function List({
  store,
  models,
  now,
  said,
  pick,
}: {
  store: Store;
  models: Models;
  now: string;
  said: number;
  pick: (model: Model) => void;
}) {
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
        The model server does not answer. The model is{" "}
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
              onClick={() => pick(model)}
            >
              <span className="flex items-baseline gap-2">
                <span className="min-w-0 flex-1 font-medium wrap-anywhere">{model.name}</span>
                {(model === chosen || model.name === now) && (
                  <span className="shrink-0 text-[13px] font-medium text-accent">chosen</span>
                )}
              </span>
              {(model === given[0]
                ? ["the server does not list it"]
                : known(model, models, said)
              ).map((line) => (
                <span key={line} className="block text-[13px] wrap-anywhere text-muted">
                  {line}
                </span>
              ))}
            </button>
            {models.kind === "ollama" && <Unload store={store} model={model} />}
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
        {models.kind === "ollama" && models.models.some((m) => m.loaded) && (
          <p>
            Unloading a model frees its memory. Other programs may be using it, which is not known
            here.
          </p>
        )}
        {models.models.some(isShort) && <p>{HOW}</p>}
      </div>
    </>
  );
}

/** The button with a model's name, and the list it opens to pick another. */
function Picker({
  store,
  now,
  said = 0,
  pick,
  children,
}: {
  store: Store;
  now?: string;
  said?: number;
  pick: (model: Model, models: Models) => void;
  children?: ReactNode;
}) {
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
  if (!models) return <p className="h-7.5 truncate text-sm text-muted">{now}</p>;
  const name = now ?? models.given;
  const over = () => {
    setOpen(false);
    // The list goes away with what had the focus.
    button.current?.focus();
  };
  return (
    <div onKeyDown={(e) => e.key === "Escape" && over()}>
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
        <span className="truncate">{name}</span>
      </button>
      {open && (
        <div
          className="mt-1.5 max-h-[50dvh] overflow-y-auto rounded-xl border border-line bg-panel p-1.5 text-sm compact:rounded-lg"
          role="group"
          aria-label="Models"
        >
          {children && <div className="px-2.5 pt-1 pb-1.5 compact:px-2">{children}</div>}
          <List
            store={store}
            models={models}
            now={name}
            said={said}
            pick={(model) => {
              pick(model, models);
              over();
            }}
          />
        </div>
      )}
    </div>
  );
}

/** The model of a new task. */
export function Choose({ store }: { store: Store }) {
  return (
    <div className="mb-1.5">
      <Picker
        store={store}
        now={store.model}
        pick={(model, models) =>
          store.setModel(model === named(models, models.given) ? undefined : model.name)
        }
      />
    </div>
  );
}

/** The model of a task, which another may take the place of. */
export function Change({ store, task, model }: { store: Store; task: Task; model: string }) {
  const [failed, setFailed] = useState<string>();
  if (task.state === "ended") return null;
  const lines = store.open(task.id).talk.lines();
  // Some three characters a token: an estimate.
  const copies = store.copies(task).map((t) => `“${t.name}”`);
  const said = lines.reduce((all, line) => all + line.text.length, 0) / 3;
  return (
    <div className="mt-1.5 max-w-3xl">
      <Picker
        store={store}
        now={model}
        said={said}
        pick={(to) => {
          if (to.name === model) return;
          setFailed(undefined);
          void store.change(task.id, to.name).then(setFailed);
        }}
      >
        Another model goes on from the next question, with the same files and tools. It reads the
        whole conversation again, so its first answer is slower.
        {copies.length > 0 && ` It is changed for the copies too: ${copies.join(", ")}.`}
      </Picker>
      {failed && (
        <p className="mt-1 text-sm text-danger" role="alert">
          Not changed: {failed}.
        </p>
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
