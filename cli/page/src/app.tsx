import { type KeyboardEvent as Press, useEffect, useSyncExternalStore } from "react";
import { Box, focusBox } from "./box.tsx";
import { Conversation, Mark } from "./conversation.tsx";
import { Groups } from "./groups.tsx";
import { Logo } from "./logo.tsx";
import { type Link, type Mode, NEW, type Store } from "./store.ts";
import type { Task } from "./server.ts";

/** The green bar of the task one is in. */
const HERE =
  "before:absolute before:inset-y-1.5 before:left-0 before:w-0.75 before:rounded-full before:bg-accent";

/** A task. The list is one `stop` of the Tab key, and arrows move in it. */
function Row({ store, task, stop }: { store: Store; task: Task; stop: boolean }) {
  const news = store.news(task);
  const is = news ? "news" : task.state === "working" ? "working" : "";
  const said = { news: ", new answer", working: ", working", "": "" }[is];
<<<<<<< 034c3060311c79314903d5538241a1848ddc55a6
  const current = store.current === task.id && store.view === "task";
=======
  const current = store.current === task.id;
>>>>>>> f97d5e3fcb00200863ee94085a0ce7e1904f987d
  return (
    <li>
      <button
        className={`relative flex h-9 w-full items-center gap-2 rounded px-2 text-left text-sm hover:bg-hover compact:h-7.5 ${
          current ? `bg-hover font-semibold ${HERE}` : news ? "font-semibold" : "text-muted"
        }`}
        aria-current={current}
        tabIndex={stop ? 0 : -1}
        onClick={() => {
          store.go(task.id);
          // Where the list goes away, and nothing where it stays.
          document.getElementById("tasks")?.focus();
        }}
        onPointerEnter={() => void store.ask(task.id)}
        onFocus={() => void store.ask(task.id)}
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

function arrows(e: Press) {
  const row = (e.target as HTMLElement).closest("li");
  const to = { ArrowDown: row?.nextElementSibling, ArrowUp: row?.previousElementSibling }[e.key];
  if (!to) return;
  e.preventDefault();
  to.querySelector("button")?.focus();
}

function Fresh({ store }: { store: Store }) {
  if (!store.fresh) return null;
  return (
    <button className="button" onClick={() => begin(store)}>
      New task
    </button>
  );
}

/** What a narrow page has in the place of the list. */
function Bar({ store }: { store: Store }) {
  const news = store.tasks.some((t) => store.news(t));
  return (
    <div className="flex items-center justify-between bg-panel p-2 md:hidden compact:p-1">
      <button
        id="tasks"
        className="button flex items-center gap-1.5"
        aria-expanded={store.list}
        onClick={() => store.setList(!store.list)}
      >
        <svg
          className="size-4"
          viewBox="0 0 16 16"
          stroke="currentColor"
          strokeWidth="1.5"
          strokeLinecap="round"
          aria-hidden="true"
        >
          <path d="M2.5 4h11M2.5 8h11M2.5 12h11" />
        </svg>
        Tasks
        {news && (
          <>
            <Mark is="news" />
            <span className="sr-only">, new answer</span>
          </>
        )}
      </button>
      <Fresh store={store} />
    </div>
  );
}

function Side({ store }: { store: Store }) {
  const stop = store.tasks.find((t) => t.id === store.current) ?? store.tasks[0];
  return (
    <nav
      className={`flex shrink-0 flex-col bg-panel max-md:min-h-0 max-md:flex-1 md:w-64 md:compact:w-62 ${
        store.list ? "" : "max-md:hidden"
      }`}
      aria-label="Tasks"
    >
      <div className="flex items-center justify-between p-2.5 pl-4 max-md:hidden compact:p-1.5 compact:pl-3">
        <Logo />
        <Fresh store={store} />
      </div>
<<<<<<< 034c3060311c79314903d5538241a1848ddc55a6
      <div className="mx-2.5 mb-1 flex gap-1.5 max-md:mt-2.5 compact:mx-1.5">
        <button
          className="button flex-1"
          aria-current={store.view === "cell"}
          onClick={() => store.show("cell")}
        >
          New cell
        </button>
        <button
          className="button flex-1"
          aria-current={store.view === "groups"}
          onClick={() => store.show("groups")}
        >
          Groups
        </button>
      </div>
=======
>>>>>>> f97d5e3fcb00200863ee94085a0ce7e1904f987d
      <ul className="flex-1 overflow-y-auto p-1.5" onKeyDown={arrows}>
        {store.tasks.map((task) => (
          <Row key={task.id} store={store} task={task} stop={task === stop} />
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
        <a className="px-1 text-[13px] text-muted hover:text-text" href="/licences.txt">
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
  [
    "/",
    "write",
    (store) => {
      store.setList(false);
      focusBox();
    },
  ],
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
      className="flex h-dvh flex-col bg-bg text-[15px]/[1.6] text-text compact:leading-normal"
    >
      <p
        role="status"
        className="bg-panel px-4 text-center text-sm not-empty:border-b not-empty:border-line not-empty:py-2"
      >
        {SAID[store.link]}
      </p>
      {!blank && (
        <div className="flex min-h-0 flex-1 max-md:flex-col">
          <Bar store={store} />
          <Side store={store} />
          <main
            className={`flex min-h-0 min-w-0 flex-1 flex-col ${store.list ? "max-md:hidden" : ""} ${
<<<<<<< 034c3060311c79314903d5538241a1848ddc55a6
              task || store.view !== "task" ? "" : "justify-center compact:justify-end"
            }`}
          >
            {store.view === "cell" ? (
              <Maker store={store} />
            ) : store.view === "groups" ? (
              <Groups store={store} />
            ) : task ? (
              <>
                <Head key={`head ${task.id}`} store={store} task={task} />
                {task.designer && (
                  <p className="px-6 pb-2 text-sm text-muted max-md:px-4 compact:px-4 compact:pb-1">
                    {task.group
                      ? `It makes cells within the rules of ${task.group}, and asks you for anything else.`
                      : "It proposes a cell for what you say. It makes none: you do, once you have seen what the cell gets."}
                  </p>
                )}
                {task.bare && !task.designer && (
=======
              task ? "" : "justify-center compact:justify-end"
            }`}
          >
            {task ? (
              <>
                <h1 className="truncate px-6 py-3 text-[17px] max-md:px-4 font-semibold compact:px-4 compact:py-2 compact:text-[15px]">
                  {task.name}
                </h1>
                {task.bare && (
>>>>>>> f97d5e3fcb00200863ee94085a0ce7e1904f987d
                  <p className="px-6 pb-2 text-sm text-muted max-md:px-4 compact:px-4 compact:pb-1">
                    Its agent has no tools: it can only talk.
                  </p>
                )}
                <Conversation key={task.id} store={store} task={task} />
              </>
            ) : (
              <h1 className="p-4 text-center text-2xl compact:text-xl">
                {store.fresh ? "What should we do?" : "There is no task."}
              </h1>
            )}
<<<<<<< 034c3060311c79314903d5538241a1848ddc55a6
            {store.view === "task" && !task?.made && (task || store.fresh) && (
              <Box store={store} task={task} />
            )}
=======
            {(task || store.fresh) && <Box store={store} task={task} />}
>>>>>>> f97d5e3fcb00200863ee94085a0ce7e1904f987d
          </main>
        </div>
      )}
      {!blank && store.mode === "compact" && (
        <p className="flex flex-wrap gap-x-4 border-t border-line bg-panel px-3 py-1 text-[13px] text-muted max-md:hidden">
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
