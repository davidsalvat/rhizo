import { useEffect, useSyncExternalStore } from "react";
import { Box, focusBox } from "./box.tsx";
import { Conversation, Mark } from "./conversation.tsx";
import { Logo } from "./logo.tsx";
import { type Link, type Mode, NEW, type Store } from "./store.ts";
import type { Task } from "./server.ts";

function Row({ store, task }: { store: Store; task: Task }) {
  const news = store.news(task);
  const is = news ? "news" : task.state === "working" ? "working" : "";
  const said = { news: ", new answer", working: ", working", "": "" }[is];
  const current = store.current === task.id;
  return (
    <li>
      <button
        className={`flex h-9 w-full items-center gap-2 rounded px-2 text-left hover:bg-hover compact:h-6.5 ${
          current ? "bg-hover" : news ? "font-semibold" : "text-muted"
        }`}
        aria-current={current}
        onClick={() => store.go(task.id)}
        onPointerEnter={() => store.ask(task.id)}
        onFocus={() => store.ask(task.id)}
      >
        <Mark is={is} />
        <span className="truncate">{task.name}</span>
        <span className="sr-only">
          {said}
          {task.state === "ended" && ", ended"}
        </span>
      </button>
    </li>
  );
}

const MODES: [Mode, string][] = [
  ["comfortable", "Comfortable"],
  ["compact", "Compact"],
];

function Side({ store }: { store: Store }) {
  return (
    <nav className="flex w-64 shrink-0 flex-col bg-panel compact:w-58" aria-label="Tasks">
      <div className="flex items-center justify-between p-2.5 pl-4 compact:p-1.5 compact:pl-3">
        <Logo />
        {store.fresh && (
          <button className="button" onClick={() => begin(store)}>
            New task
          </button>
        )}
      </div>
      <ul className="flex-1 overflow-y-auto p-1.5">
        {store.tasks.map((task) => (
          <Row key={task.id} store={store} task={task} />
        ))}
      </ul>
      <div className="flex items-center justify-between p-2 compact:p-1.5">
        <div className="flex gap-0.5" role="group" aria-label="Density">
          {MODES.map(([mode, name]) => (
            <button
              key={mode}
              className="button text-muted aria-pressed:bg-hover aria-pressed:text-text not-aria-pressed:bg-panel"
              aria-pressed={store.mode === mode}
              onClick={() => store.setMode(mode)}
            >
              {name}
            </button>
          ))}
        </div>
        <a className="px-1 text-xs text-muted hover:text-text" href="/licences.txt">
          Licences
        </a>
      </div>
    </nav>
  );
}

function begin(store: Store) {
  store.go(NEW);
  focusBox();
}

/** Goes `by` tasks down the list. */
function move(store: Store, by: number) {
  const at = store.tasks.findIndex((t) => t.id === store.current);
  const next = store.tasks[at < 0 ? 0 : at + by];
  if (next) store.go(next.id);
}

/** The compact mode's keys, what each does and its name. */
const KEYS: [string, string, (store: Store) => void][] = [
  ["j", "next", (store) => move(store, 1)],
  ["k", "previous", (store) => move(store, -1)],
  [
    "a",
    "next answer",
    (store) => {
      const news = store.tasks.find((t) => store.news(t));
      if (news) store.go(news.id);
    },
  ],
  ["n", "new task", (store) => store.fresh && begin(store)],
  ["/", "write", focusBox],
];

function useKeys(store: Store) {
  useEffect(() => {
    const press = (e: KeyboardEvent) => {
      const at = e.target as HTMLElement;
      const types = at.matches("input, textarea, [contenteditable]");
      if (e.key === "Escape" && types && !e.isComposing) return at.blur();
      if (types || store.mode !== "compact" || e.ctrlKey || e.metaKey || e.altKey) return;
      const key = KEYS.find(([key]) => key === e.key.toLowerCase());
      if (!key) return;
      e.preventDefault();
      key[2](store);
    };
    addEventListener("keydown", press);
    return () => removeEventListener("keydown", press);
  }, [store]);
}

const SAID: Record<Link, string> = {
  waiting: "",
  inside: "",
  lost: "The server does not answer. Trying again.",
  outside:
    "This browser is not let in: its link was used already, or its session ended. Press Enter in the terminal for a new link.",
};

export function App({ store }: { store: Store }) {
  useSyncExternalStore(store.subscribe, store.snapshot);
  useKeys(store);
  const news = store.tasks.filter((t) => store.news(t)).length;
  useEffect(() => {
    document.title = news ? `(${news}) rhizo` : "rhizo";
  }, [news]);
  const task = store.task(store.current);
  // Nothing is known yet, or nothing may be.
  const blank = store.link === "outside" || (store.link !== "inside" && !store.tasks.length);
  return (
    <div
      data-mode={store.mode}
      className="flex h-dvh flex-col bg-bg text-[15px]/[1.6] text-text compact:text-[13px]/[1.45]"
    >
      <p
        role="status"
        className="bg-panel px-4 text-center text-sm not-empty:border-b not-empty:border-line not-empty:py-2"
      >
        {SAID[store.link]}
      </p>
      {!blank && (
        <div className="flex min-h-0 flex-1">
          <Side store={store} />
          <main
            className={`flex min-w-0 flex-1 flex-col ${task ? "" : "justify-center compact:justify-end"}`}
          >
            {task ? (
              <>
                <h1 className="truncate px-6 py-3 text-[17px] font-semibold compact:px-3 compact:py-1.5 compact:text-[13px]">
                  {task.name}
                </h1>
                <Conversation key={task.id} store={store} task={task} />
              </>
            ) : (
              <h1 className="p-4 text-center text-2xl compact:text-[15px]">
                {store.fresh ? "What should we do?" : "There is no task."}
              </h1>
            )}
            {(task || store.fresh) && <Box key={store.current} store={store} task={task} />}
          </main>
        </div>
      )}
      {!blank && store.mode === "compact" && (
        <p className="flex flex-wrap gap-x-4 border-t border-line bg-panel px-3 py-0.5 text-xs text-muted">
          {KEYS.map(([key, does]) => (
            <span key={key}>
              <kbd className="mr-1.5 font-mono text-text">{key.toUpperCase()}</kbd>
              {does}
            </span>
          ))}
          <span>
            <kbd className="mr-1.5 font-mono text-text">Esc</kbd>leave the box
          </span>
        </p>
      )}
    </div>
  );
}
