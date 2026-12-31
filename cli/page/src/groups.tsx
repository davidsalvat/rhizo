// Groups of cells (design D4 and D5 of `add-cell-creator`): totals that the
// kernel holds, and rules within which a cell is made without asking.

import { useCallback, useEffect, useState } from "react";
import { FIELD, Field, REST, reason, Rows } from "./maker.tsx";
import type { Card, Choices, Group, Rules, RulesCard } from "./server.ts";
import type { Store } from "./store.ts";

/** How often the groups are asked for, in milliseconds: their cells end. */
const AGAIN = 5_000;

const EMPTY: Rules = {
  name: "",
  memory: "",
  cpus: "",
  "cpu-time": "",
  cells: "",
  network: "",
  "each-memory": "",
  "each-cpus": "",
  programs: [],
  images: [],
  skills: [],
  models: [],
};

/** The rules with one text, and what is left out of each. */
const LIMITS = [
  ["memory", "Memory, all together", "512M"],
  ["cpus", "CPUs, all together", "1"],
  ["cells", "Cells at once", "4"],
  ["cpu-time", "CPU time, all together", "24h"],
  ["each-memory", "Memory of each", "128M"],
  ["each-cpus", "CPUs of each", "1"],
] as const;

function One({ store, group, again }: { store: Store; group: Group; again: () => void }) {
  const [asks, setAsks] = useState(false);
  const [busy, setBusy] = useState(false);
  const [why, setWhy] = useState("");
  const [did, setDid] = useState<Card["rows"]>();
  const runs = group.cells !== null;
  const does = async (what: Promise<void>) => {
    setBusy(true);
    setWhy("");
    await what.catch((e: unknown) => setWhy(reason(e)));
    setBusy(false);
    setAsks(false);
    again();
  };
  return (
    <li className="rounded-xl border border-line p-4 compact:rounded-lg compact:p-3">
      <div className="flex items-center gap-3">
        <h2 className="min-w-0 flex-1 truncate font-semibold">{group.name}</h2>
        <span className="text-sm text-muted">
          {runs ? `Runs, ${group.cells} of ${group.most} cells` : "Stopped"}
        </span>
        {!runs && (
          <button
            className="button"
            disabled={busy}
            onClick={() => void does(store.server.startGroup({ group: group.name }, group.code))}
          >
            Start
          </button>
        )}
        {runs && !asks && (
          <button className="button" onClick={() => setAsks(true)}>
            Stop all
          </button>
        )}
      </div>
      {runs && asks && (
        <div
          className="mt-2 flex flex-wrap items-center gap-2 rounded-lg border border-line px-3 py-2 text-sm"
          role="group"
          aria-label="Stop the group"
          onKeyDown={(e) => e.key === "Escape" && setAsks(false)}
        >
          <p className="min-w-52 flex-1">
            Stop all of {group.name}? Its cells end, and what they hold is lost. Its rules stay.
          </p>
          <span className="flex gap-2">
            <button className="button" autoFocus onClick={() => setAsks(false)}>
              Keep it
            </button>
            <button
              className="button text-danger"
              disabled={busy}
              onClick={() => void does(store.server.stopGroup(group.name))}
            >
              Stop
            </button>
          </span>
        </div>
      )}
      {why && (
        <p className="mt-1 text-sm wrap-anywhere text-danger" role="alert">
          {why}
        </p>
      )}
      <Rows rows={group.rows} />
      <button
        className="button mt-2"
        disabled={busy}
        onClick={() => void does(store.server.summary(group.name).then(setDid))}
      >
        {did ? "Look again" : "What it did"}
      </button>
      {did && (
        <section aria-label={`What ${group.name} did`}>
          <Rows rows={did} />
        </section>
      )}
    </li>
  );
}

/** The names of `all` that are ticked in `chosen`. */
function Ticks(props: {
  name: string;
  all: string[];
  chosen: string[];
  set: (to: string[]) => void;
}) {
  const { name, all, chosen, set } = props;
  if (!all.length) return null;
  return (
    <fieldset>
      <legend className="text-sm font-medium">{name}</legend>
      {all.map((one) => (
        <label key={one} className="flex gap-2 py-0.5 text-sm">
          <input
            type="checkbox"
            className="mt-1 size-4 accent-accent"
            checked={chosen.includes(one)}
            onChange={(e) => {
              const others = chosen.filter((c) => c !== one);
              set(e.target.checked ? [...others, one] : others);
            }}
          />
          {one}
        </label>
      ))}
    </fieldset>
  );
}

function Form({ store, choices, again }: { store: Store; choices?: Choices; again: () => void }) {
  const [rules, setRules] = useState(EMPTY);
  const [card, setCard] = useState<RulesCard>();
  const [why, setWhy] = useState("");
  const [busy, setBusy] = useState(false);
  const set = (change: Partial<Rules>) => setRules({ ...rules, ...change });
  const failed = (e: unknown) => {
    setCard(undefined);
    setWhy(reason(e));
  };

  // The card is of what the form says now, or there is none.
  useEffect(() => {
    setCard(undefined);
    setWhy("");
    if (!rules.name.trim()) return;
    let over = false;
    const timer = setTimeout(() => {
      store.server.rules(rules).then(
        (card) => over || setCard(card),
        (e: unknown) => over || failed(e),
      );
    }, REST);
    return () => {
      over = true;
      clearTimeout(timer);
    };
  }, [store, rules]);

  const start = async () => {
    if (!card || busy) return;
    setBusy(true);
    try {
      await store.server.startGroup({ rules }, card.code);
      setRules(EMPTY);
    } catch (e) {
      failed(e);
    }
    setBusy(false);
    again();
  };
  return (
    <form
      className="grid gap-x-8 gap-y-6 md:grid-cols-2"
      aria-label="New group"
      onSubmit={(e) => {
        e.preventDefault();
        void start();
      }}
    >
      <div className="space-y-4 compact:space-y-3">
        <Field name="Name">
          <input
            className={FIELD}
            value={rules.name}
            autoComplete="off"
            spellCheck={false}
            onChange={(e) => set({ name: e.target.value })}
          />
        </Field>
        <div className="grid grid-cols-2 items-end gap-3">
          {LIMITS.map(([key, name, least]) => (
            <Field key={key} name={name}>
              <input
                className={FIELD}
                value={rules[key]}
                placeholder={least}
                autoComplete="off"
                onChange={(e) => set({ [key]: e.target.value })}
              />
            </Field>
          ))}
        </div>
        <Field name="Network" note="none, full, or addresses such as tcp:1.2.3.4:443.">
          <input
            className={FIELD}
            value={rules.network}
            placeholder="none"
            autoComplete="off"
            onChange={(e) => set({ network: e.target.value })}
          />
        </Field>
        <Ticks
          name="Programs"
          all={["python"]}
          chosen={rules.programs}
          set={(programs) => set({ programs })}
        />
        <Ticks
          name="Images"
          all={choices?.images ?? []}
          chosen={rules.images}
          set={(images) => set({ images })}
        />
        <Ticks
          name="Skills"
          all={choices?.skills.map((s) => s.name) ?? []}
          chosen={rules.skills}
          set={(skills) => set({ skills })}
        />
        <Ticks
          name="Models, for agents"
          all={choices?.models.map((m) => `${m.name} ${m.server}`) ?? []}
          chosen={rules.models}
          set={(models) => set({ models })}
        />
      </div>
      <div>
        <div className="rounded-xl border border-line p-4 md:sticky md:top-0 compact:rounded-lg compact:p-3">
          <div role="region" aria-label="Card" aria-live="polite">
            {card ? (
              <>
                <h3 className="font-semibold">What {card.name} may do without asking</h3>
                <Rows rows={card.rows} />
              </>
            ) : (
              <p className={why ? "wrap-anywhere text-danger" : "text-muted"}>
                {why || "What the group may do shows here."}
              </p>
            )}
          </div>
          <button
            className="mt-4 cursor-pointer rounded-lg bg-accent px-4 py-1.5 font-medium text-on-accent disabled:cursor-default disabled:bg-hover disabled:text-muted compact:rounded-md"
            disabled={!card || busy}
          >
            {busy ? "Starting it" : "Start it"}
          </button>
        </div>
      </div>
    </form>
  );
}

export function Groups({ store }: { store: Store }) {
  const [groups, setGroups] = useState<Group[]>();
  const [choices, setChoices] = useState<Choices>();
  const [why, setWhy] = useState("");
  const again = useCallback(() => {
    store.server.groups().then(
      (groups) => {
        setGroups(groups);
        setWhy("");
      },
      (e: unknown) => setWhy(reason(e)),
    );
  }, [store]);
  useEffect(() => {
    store.server.choices().then(setChoices, () => {});
    again();
    const timer = setInterval(() => document.hidden || again(), AGAIN);
    return () => clearInterval(timer);
  }, [store, again]);
  return (
    <div className="mx-auto w-full max-w-5xl flex-1 overflow-y-auto p-6 max-md:p-4 compact:p-4">
      <h1 className="text-2xl compact:text-xl">Groups</h1>
      <p className="mb-4 text-sm text-muted">
        You approve the rules of a group once. A cell within them is made without asking, and all
        its cells together never get more than its totals. Your files are always asked.
      </p>
      {why && (
        <p className="mb-4 wrap-anywhere text-danger" role="alert">
          {why}
        </p>
      )}
      {groups && groups.length > 0 && (
        <ul className="mb-8 space-y-3" aria-label="Groups">
          {groups.map((group) => (
            <One key={group.name} store={store} group={group} again={again} />
          ))}
        </ul>
      )}
      <h2 className="mb-3 text-lg font-semibold">New group</h2>
      <Form store={store} choices={choices} again={again} />
    </div>
  );
}
