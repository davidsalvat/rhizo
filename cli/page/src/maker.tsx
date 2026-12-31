// A cell made by hand (design D7 of `add-cell-creator`): the form is a sheet,
// and the card what the server read in it. Only the server draws figures.

import { type ReactNode, useEffect, useState } from "react";
import { type Beyond, type Card, type Choices, Outside, Refused, type Sheet } from "./server.ts";
import type { Store } from "./store.ts";

/** How long the form rests before its card is asked for, in milliseconds. */
export const REST = 300;

const NONE: Choices = { images: [], skills: [], groups: [], models: [], kept: [] };

/** What is left out, as the server has it. */
const LIMITS = [
  ["memory", "Memory", "128M"],
  ["cpus", "CPUs", "1"],
  ["cpu-time", "CPU time", "10m"],
  ["ends", "Ends after", "24h"],
  ["unused", "Suspended without work after", "1h"],
] as const;

export const FIELD =
  "w-full rounded-md border border-line bg-bg px-2.5 py-1.5 outline-none placeholder:text-muted focus:border-edge max-md:text-base compact:px-2 compact:py-1";

export function Field({
  name,
  note,
  children,
}: {
  name: string;
  note?: string;
  children: ReactNode;
}) {
  return (
    <label className="block">
      <span className="text-sm font-medium">{name}</span>
      {children}
      {note && <span className="text-[13px] text-muted">{note}</span>}
    </label>
  );
}

/** The form filled in by an agent, from what one says. */
function Asker({ store, groups }: { store: Store; groups: string[] }) {
  const [text, setText] = useState("");
  const [why, setWhy] = useState("");
  const [busy, setBusy] = useState(false);
  const ask = async () => {
    if (!text.trim() || busy) return;
    setBusy(true);
    try {
      await store.design(text, store.maker.group);
    } catch (e) {
      setWhy(reason(e));
      setBusy(false);
    }
  };
  return (
    <form
      className="mb-6"
      aria-label="Ask for a cell"
      onSubmit={(e) => {
        e.preventDefault();
        void ask();
      }}
    >
      <Field
        name="Say what you need"
        note={
          store.maker.group
            ? `The model proposes it. Within the rules of ${store.maker.group} it is made at once; you are asked for anything else.`
            : "The model fills in the form, and you go on from there."
        }
      >
        <textarea
          className={`${FIELD} field-sizing-content max-h-60 min-h-16`}
          value={text}
          placeholder="A cell that prints the first hundred primes with Python, without internet"
          onChange={(e) => setText(e.target.value)}
        />
      </Field>
      <div className="mt-1.5 flex flex-wrap items-center gap-x-4 gap-y-1.5">
        <button className="button" disabled={!text.trim() || busy}>
          {busy ? "Asking" : store.maker.group ? "Have it made" : "Fill it in for me"}
        </button>
        {groups.length > 0 && (
          <label className="flex items-center gap-2 text-sm">
            For the group
            <select
              className="rounded-md border border-line bg-bg px-2 py-1 outline-none focus:border-edge"
              value={store.maker.group}
              onChange={(e) => store.setMaker({ group: e.target.value })}
            >
              <option value="">none</option>
              {groups.map((name) => (
                <option key={name}>{name}</option>
              ))}
            </select>
          </label>
        )}
      </div>
      {why && (
        <p className="mt-1 text-sm wrap-anywhere text-danger" role="alert">
          {why}
        </p>
      )}
    </form>
  );
}

/** The sheet as it is sent: no empty rows. */
function clean(sheet: Sheet): Sheet {
  return { ...sheet, files: sheet.files.filter((f) => f.from.trim() || f.at.trim()) };
}

/** What the server read, line by line. */
export function Rows({ rows }: Pick<Card, "rows">) {
  return (
    <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm">
      {rows.map(([name, text], i) => (
        <div
          key={i}
          className={`col-span-2 grid grid-cols-subgrid ${name === "CAREFUL" ? "font-semibold text-danger" : ""}`}
        >
          <dt className={name === "CAREFUL" ? "" : "text-muted"}>{name.trim()}</dt>
          <dd className="wrap-anywhere whitespace-pre-line">{text}</dd>
        </div>
      ))}
    </dl>
  );
}

/** Why the server did not do something, for people. */
export function reason(e: unknown): string {
  if (e instanceof Outside) return "This browser is not let in any more.";
  return e instanceof Refused ? e.message : "The server does not answer.";
}

/** What the rules of a group do not allow. */
export function Beyonds({ of }: { of: Beyond[] }) {
  if (!of.length) return null;
  return (
    <ul className="mt-2 rounded-md border border-danger px-3 py-2 text-sm">
      {of.map((o, i) => (
        <li key={i} className="wrap-anywhere">
          <strong className="text-danger">Outside the group's rules: {o.what}.</strong> Asks for{" "}
          {o.asks}; allowed: {o.allowed}
        </li>
      ))}
    </ul>
  );
}

/** The cells kept. One of them fills the form in. */
function Kept({
  of,
  open,
  forget,
}: {
  of: Sheet[];
  open: (sheet: Sheet) => void;
  forget: (name: string) => Promise<void>;
}) {
  const [going, setGoing] = useState("");
  if (!of.length) return null;
  return (
    <section className="mb-6" aria-label="Kept cells">
      <h2 className="text-sm font-medium">Kept</h2>
      <ul>
        {of.map((sheet) => (
          <li key={sheet.name} className="flex items-center gap-3 border-b border-line py-1.5">
            <span className="min-w-0 flex-1 truncate text-sm">
              <strong className="font-medium">{sheet.name}</strong>
              {sheet.purpose && `: ${sheet.purpose}`}
            </span>
            <button className="button" onClick={() => open(sheet)} aria-label={`Use ${sheet.name}`}>
              Use
            </button>
            <button
              className="button"
              aria-label={`${going === sheet.name ? "Yes, forget" : "Forget"} ${sheet.name}`}
              onClick={() => {
                if (going !== sheet.name) return setGoing(sheet.name);
                setGoing("");
                void forget(sheet.name);
              }}
            >
              {going === sheet.name ? "Yes, forget" : "Forget"}
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}

/** The card, and what of it is outside the group's rules. */
function Shown({ card }: { card: Card }) {
  return (
    <>
      <h2 className="font-semibold">What {card.name} gets</h2>
      <Beyonds of={card.outside} />
      <Rows rows={card.rows} />
    </>
  );
}

export function Maker({ store }: { store: Store }) {
  const [choices, setChoices] = useState(NONE);
  const [card, setCard] = useState<Card>();
  const [why, setWhy] = useState("");
  const [busy, setBusy] = useState(false);
  const { sheet, group } = store.maker;
  const key = JSON.stringify([clean(sheet), group]);

  const look = () => store.server.choices().then(setChoices, () => {});
  useEffect(() => {
    void look();
    // oxlint-disable-next-line react-hooks/exhaustive-deps
  }, [store]);

  const failed = (e: unknown) => {
    setCard(undefined);
    setWhy(reason(e));
  };

  // The card is of what the form says now, or there is none.
  useEffect(() => {
    setCard(undefined);
    setWhy("");
    if (!sheet.program && !sheet.image && !sheet.model) return;
    let over = false;
    const timer = setTimeout(() => {
      store.server.card(clean(sheet), group).then(
        (card) => over || setCard(card),
        (e: unknown) => over || failed(e),
      );
    }, REST);
    return () => {
      over = true;
      clearTimeout(timer);
    };
    // `key` is all that the card is of.
    // oxlint-disable-next-line react-hooks/exhaustive-deps
  }, [store, key]);

  const set = (change: Partial<Sheet>) => store.setMaker({ sheet: { ...sheet, ...change } });
  const text = (name: "name" | "purpose" | "program" | "image" | "network", more?: object) => (
    <input
      className={FIELD}
      value={sheet[name]}
      onChange={(e) => set({ [name]: e.target.value })}
      autoComplete="off"
      spellCheck={false}
      {...more}
    />
  );

  const make = async () => {
    if (!card || busy) return;
    setBusy(true);
    try {
      await store.make(clean(sheet), group, card.code);
    } catch (e) {
      failed(e);
      setBusy(false);
    }
  };

  const keep = async () => {
    if (!card || busy) return;
    setBusy(true);
    try {
      await store.server.keep(clean(sheet), group, card.code);
      await look();
    } catch (e) {
      failed(e);
    }
    setBusy(false);
  };
  const isKept = choices.kept.some((k) => k.name === card?.name);

  return (
    <div className="mx-auto w-full max-w-5xl flex-1 overflow-y-auto p-6 max-md:p-4 compact:p-4">
      <h1 className="text-2xl compact:text-xl">New cell</h1>
      <p className="mb-4 text-sm text-muted">
        It begins closed: no network, no files of yours, and little of everything. You see what it
        gets before it is made, unless it is within the rules of a group.
      </p>
      {store.fresh && <Asker store={store} groups={choices.groups} />}
      <Kept
        of={choices.kept}
        open={(sheet) => store.setMaker({ sheet })}
        forget={(name) => store.server.forget(name).then(look, failed)}
      />
      <form
        className="grid gap-x-8 gap-y-6 md:grid-cols-2"
        aria-label="New cell"
        onSubmit={(e) => {
          e.preventDefault();
          void make();
        }}
      >
        <div className="space-y-4 compact:space-y-3">
          {choices.models.length > 0 && (
            <Field
              name="An agent to talk to"
              note="It has a model and skills. It has no tools yet: it can only talk."
            >
              <select
                className={FIELD}
                value={sheet.model?.name ?? ""}
                onChange={(e) => {
                  const model = choices.models.find((m) => m.name === e.target.value);
                  // What an agent has no use for would be refused.
                  const none = { program: "", image: "", args: [], network: "", files: [] };
                  set(model ? { ...none, model } : { model });
                }}
              >
                <option value="">no: a program</option>
                {choices.models.map(({ name }) => (
                  <option key={name}>{name}</option>
                ))}
              </select>
            </Field>
          )}
          {!sheet.model && (
            <>
              <Field name="Program" note="One that Rhizo brings, such as python.">
                {text("program", { disabled: sheet.image !== "", placeholder: "python" })}
              </Field>
              <Field name="Or image" note="Pulled with `rhizo image pull`, or the path of a file.">
                {text("image", {
                  disabled: sheet.program !== "",
                  placeholder: "oven/bun:1.5.0-distroless",
                  list: "images",
                })}
                <datalist id="images">
                  {choices.images.map((name) => (
                    <option key={name} value={name} />
                  ))}
                </datalist>
              </Field>
              <Field name="Arguments" note="One in each line.">
                <textarea
                  className={`${FIELD} field-sizing-content max-h-60 min-h-16 font-mono text-sm`}
                  value={sheet.args.join("\n")}
                  spellCheck={false}
                  onChange={(e) => set({ args: e.target.value ? e.target.value.split("\n") : [] })}
                />
              </Field>
            </>
          )}
          <div className="grid grid-cols-2 gap-3">
            <Field name="Name">{text("name")}</Field>
            <Field name="What it is for">{text("purpose")}</Field>
            {LIMITS.map(([key, name, least]) => (
              <Field key={key} name={name}>
                <input
                  className={FIELD}
                  value={sheet[key]}
                  placeholder={sheet.model && key === "memory" ? "32M" : least}
                  autoComplete="off"
                  onChange={(e) => set({ [key]: e.target.value })}
                />
              </Field>
            ))}
          </div>
          {!sheet.model && (
            <>
              <Field name="Network" note="none, full, or addresses such as tcp:1.2.3.4:443.">
                {text("network", { placeholder: "none" })}
              </Field>
              <fieldset>
                <legend className="text-sm font-medium">Files of yours</legend>
                {sheet.files.map((file, i) => {
                  const put = (change: object) =>
                    set({
                      files: sheet.files.map((f, at) => (at === i ? { ...f, ...change } : f)),
                    });
                  return (
                    <div key={i} className="mb-1.5 flex gap-1.5">
                      <input
                        className={FIELD}
                        value={file.from}
                        aria-label={`File ${i + 1}, on this computer`}
                        placeholder="/home/me/data.csv"
                        onChange={(e) => put({ from: e.target.value })}
                      />
                      <input
                        className={FIELD}
                        value={file.at}
                        aria-label={`File ${i + 1}, in the cell`}
                        placeholder="/data.csv"
                        onChange={(e) => put({ at: e.target.value })}
                      />
                    </div>
                  );
                })}
                <button
                  type="button"
                  className="button"
                  onClick={() => set({ files: [...sheet.files, { from: "", at: "" }] })}
                >
                  Add a copy of a file
                </button>
              </fieldset>
            </>
          )}
          {choices.skills.length > 0 && (
            <fieldset>
              <legend className="text-sm font-medium">Skills</legend>
              {choices.skills.map((skill) => (
                <label key={skill.name} className="flex gap-2 py-0.5 text-sm">
                  <input
                    type="checkbox"
                    className="mt-1 size-4 accent-accent"
                    checked={sheet.skills.includes(skill.name)}
                    onChange={(e) => {
                      const others = sheet.skills.filter((s) => s !== skill.name);
                      set({ skills: e.target.checked ? [...others, skill.name] : others });
                    }}
                  />
                  <span>
                    <strong className="font-medium">{skill.name}</strong>: {skill.description}
                  </span>
                </label>
              ))}
            </fieldset>
          )}
          {choices.groups.length > 0 && (
            <Field name="Group" note="What the rules of a group allow is not asked.">
              <select
                className={FIELD}
                value={group}
                onChange={(e) => store.setMaker({ group: e.target.value })}
              >
                <option value="">none</option>
                {choices.groups.map((name) => (
                  <option key={name}>{name}</option>
                ))}
              </select>
            </Field>
          )}
        </div>
        <div>
          <div className="rounded-xl border border-line p-4 md:sticky md:top-0 compact:rounded-lg compact:p-3">
            <div role="region" aria-label="Card" aria-live="polite">
              {card ? (
                <Shown card={card} />
              ) : (
                <p className={why ? "wrap-anywhere text-danger" : "text-muted"}>
                  {why || "What the cell gets shows here."}
                </p>
              )}
            </div>
            <button
              className="mt-4 cursor-pointer rounded-lg bg-accent px-4 py-1.5 font-medium text-on-accent disabled:cursor-default disabled:bg-hover disabled:text-muted compact:rounded-md"
              disabled={!card || busy}
            >
              {busy ? "Making it" : "Make it"}
            </button>
            {card && (
              <>
                <button
                  type="button"
                  className="button ml-3"
                  disabled={busy || isKept}
                  onClick={() => void keep()}
                >
                  {isKept ? "Kept" : "Keep it"}
                </button>
                <p className="mt-2 text-[13px] text-muted">
                  Keeping it saves this form and any program that agents wrote for it, to make it
                  again. Not what the cell did, nor what is in your files: only where they are.
                </p>
              </>
            )}
          </div>
        </div>
      </form>
    </div>
  );
}
