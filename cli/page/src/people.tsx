// Who is inside, and how one comes in from a local network (design D5 and D6
// of `add-web-chat`).

import { useEffect, useState } from "react";
import type { Session } from "./server.ts";
import { reason } from "./maker.tsx";
import type { Store } from "./store.ts";

const FIELD =
  "mt-1 mb-4 block w-full rounded-lg border border-line px-2.5 py-1.5 outline-none focus:border-edge max-md:text-base";

/** Asks for a name and the password. */
export function Enter({ store }: { store: Store }) {
  const [name, setName] = useState(store.name);
  const [password, setPassword] = useState("");
  const [why, setWhy] = useState<string>();
  const [busy, setBusy] = useState(false);
  const enter = async () => {
    setBusy(true);
    setWhy(undefined);
    setWhy(await store.enter(name.trim(), password));
    setBusy(false);
  };
  return (
    <main className="flex flex-1 items-center justify-center overflow-y-auto p-4">
      <form
        className="w-full max-w-sm"
        onSubmit={(e) => {
          e.preventDefault();
          void enter();
        }}
      >
        <h1 className="mb-4 text-2xl compact:text-xl">Come in</h1>
        <label>
          Your name
          <input
            className={FIELD}
            autoComplete="nickname"
            required
            maxLength={32}
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        <label>
          Password
          <input
            className={FIELD}
            type="password"
            autoComplete="off"
            required
            value={password}
            onChange={(e) => setPassword(e.target.value)}
          />
        </label>
        <button className="button bg-accent text-on-accent" disabled={busy}>
          Come in
        </button>
        {why && (
          <p className="mt-3 text-sm wrap-anywhere text-danger" role="alert">
            {why}
          </p>
        )}
        <p className="mt-4 text-sm text-muted">
          The password is in the terminal of <code>rhizo web</code>, new each time it starts. Those
          inside read and write in every task, and see each other's names.
        </p>
      </form>
    </main>
  );
}

/** How often the list is asked for again, in milliseconds. */
const EACH = 5_000;

const since = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" });

function Person({ store, of, ended }: { store: Store; of: Session; ended: () => void }) {
  const [why, setWhy] = useState<string>();
  const name = of.name ?? "On the server's computer";
  const end = async () => {
    setWhy(undefined);
    await store.server.endSession(of.id).then(ended, (e: unknown) => setWhy(reason(e)));
  };
  return (
    <li className="flex flex-wrap items-center gap-x-3 border-b border-line py-2 compact:py-1">
      <div className="min-w-0 flex-1">
        <p className="wrap-anywhere">
          {name}
          {of.you && <span className="text-accent"> · you</span>}
        </p>
        <p className="text-sm text-muted">
          {of.address && `${of.address} · `}since {since.format(of.since_ms)}
        </p>
      </div>
      {(of.name !== null || !store.server.guest) && (
        <button
          className="button"
          aria-label={of.you ? "Leave" : `End the session of ${name}`}
          onClick={() => void end()}
        >
          {of.you ? "Leave" : "End"}
        </button>
      )}
      {why && (
        <p className="w-full text-sm wrap-anywhere text-danger" role="alert">
          {why}
        </p>
      )}
    </li>
  );
}

/** Who is inside. */
export function People({ store }: { store: Store }) {
  const [all, setAll] = useState<Session[]>();
  const { server } = store;
  const ask = () => void server.sessions().then(setAll, () => {});
  useEffect(() => {
    const ask = () => void server.sessions().then(setAll, () => {});
    ask();
    const timer = setInterval(ask, EACH);
    return () => clearInterval(timer);
  }, [server]);
  return (
    <div className="flex-1 overflow-y-auto">
      <div className="mx-auto max-w-3xl px-6 py-4 max-md:px-4 compact:px-4 compact:py-2">
        <h1 className="mb-2 text-[17px] font-semibold compact:text-[15px]">Who is inside</h1>
        <p className="mb-3 text-sm text-muted">
          A name is what somebody typed. Ending a session keeps nobody out who still has the
          password: for that, start <code>rhizo web</code> again.
        </p>
        <ul aria-label="Sessions">
          {all?.map((of) => (
            <Person key={of.id} store={store} of={of} ended={ask} />
          ))}
        </ul>
      </div>
    </div>
  );
}
