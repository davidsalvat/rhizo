import { type KeyboardEvent as Press, useEffect, useState, useSyncExternalStore } from "react";
import { Box, focusBox } from "./box.tsx";
import { Conversation, Mark } from "./conversation.tsx";
import { Files } from "./files.tsx";
import { Short } from "./formatted.tsx";
import { Groups } from "./groups.tsx";
import { Family } from "./ideas.tsx";
import { Logo } from "./logo.tsx";
import { Maker, reason } from "./maker.tsx";
import { Change, Little } from "./models.tsx";
import { Enter, People } from "./people.tsx";
import { beginning } from "./marks.ts";
import { type Link, type Mode, NEW, type Store } from "./store.ts";
import type { Task } from "./server.ts";
import { last } from "./talk.ts";

/** The green bar of the task one is in. */
const HERE =
  "before:absolute before:inset-y-1.5 before:left-0 before:w-0.75 before:rounded-full before:bg-accent";

/** A task. The list is one `stop` of the Tab key, and arrows move in it. */
function Row({ store, task, stop }: { store: Store; task: Task; stop: boolean }) {
  const news = store.news(task);
  const is = news ? "news" : task.state === "working" || task.writing ? "working" : "";
  const said = { news: ", new answer", working: ", working", "": "" }[is];
  const current = store.current === task.id && store.view === "task";
  // What it says is often all there is to read.
  const reads = news && task.state === "idle" && store.mode === "comfortable";
  useEffect(() => {
    if (reads) void store.ask(task.id);
  }, [store, reads, task.id, task.answer]);
  const text = reads ? last(store.open(task.id).talk.lines()) : undefined;
  const first = text && beginning(text);
  return (
    <li>
      <button
        className={`relative flex min-h-9 w-full items-center gap-2 rounded pr-2 ${task.of ? "pl-6" : "pl-2"} text-left text-sm hover:bg-hover compact:min-h-7.5 ${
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
        <span className="min-w-0">
          <span className="flex items-baseline gap-2">
            <span className="truncate">{task.name}</span>
            {store.corrects(task) && (
              <span className="shrink-0 text-[13px] font-normal">≠ Corrected</span>
            )}
          </span>
          <span className="sr-only">
            {task.of && ", an idea"}
            {said}
            {task.state === "ended" && ", ended"}
            {task.state === "suspended" && ", suspended"}
            {task.state === "unstarted" && ", not started"}
          </span>
          {first && (
            <span className="mb-1.5 line-clamp-2 font-normal wrap-anywhere text-muted">
              <Short text={first} />
            </span>
          )}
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
  const news = store.rows().some((t) => store.news(t));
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
  const rows = store.rows();
  const stop = rows.find((t) => t.id === store.current) ?? rows[0];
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
      <div className="mx-2.5 mb-1 flex gap-1.5 max-md:mt-2.5 compact:mx-1.5">
        {!store.server.guest && (
          <>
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
          </>
        )}
        {store.shared && (
          <button
            className="button flex-1"
            aria-current={store.view === "people"}
            onClick={() => store.show("people")}
          >
            People
          </button>
        )}
      </div>
      <ul className="flex-1 overflow-y-auto p-1.5" onKeyDown={arrows}>
        {rows.map((task) => (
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

/** The name of a task, and the way to delete it, which asks first. */
function Head({ store, task }: { store: Store; task: Task }) {
  // Who keeps it is where they were, by keyboard too.
  const [asks, setAsks] = useState<"no" | "yes" | "kept">("no");
  const [failed, setFailed] = useState<string>();
  const { files = false } = store.open(task.id);
  const forget = async () => {
    const why = await store.delete(task.id);
    if (why === undefined) return focusBox();
    setFailed(why);
    setAsks("kept");
  };
  return (
    <header className="px-6 py-3 max-md:px-4 compact:px-4 compact:py-2">
      <div className="flex items-center gap-3">
        <h1 className="min-w-0 flex-1 truncate text-[17px] font-semibold compact:text-[15px]">
          {task.name}
        </h1>
        {task.id > NEW && (
          <button
            className="button shrink-0 text-muted hover:text-text aria-pressed:text-accent"
            aria-pressed={files}
            onClick={() => store.setFiles(task.id, !files)}
          >
            Files
          </button>
        )}
        {task.id > NEW && asks !== "yes" && (
          <button
            className="button flex shrink-0 items-center gap-1.5 text-muted hover:text-text"
            autoFocus={asks === "kept"}
            onClick={() => {
              setFailed(undefined);
              setAsks("yes");
            }}
          >
            <svg
              className="size-3.5"
              viewBox="0 0 16 16"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.5"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M2.5 4.5h11M6 4.5v-2h4v2M4 4.5l.6 9h6.8l.6-9" />
            </svg>
            Delete task
          </button>
        )}
      </div>
      {task.model && <Change store={store} task={task} model={task.model} />}
      {asks === "yes" && (
        <div
          className="mt-2 flex flex-wrap items-center gap-2 rounded-lg border border-line px-3 py-2 text-sm"
          role="group"
          aria-label="Delete task"
          onKeyDown={(e) => e.key === "Escape" && setAsks("kept")}
        >
          <p className="min-w-52 flex-1">
            Delete this task? Its agent ends, and what was said in it is lost.
            {store.tasks.some((t) => t.of === task.id) && " So are its ideas, those set aside too."}
          </p>
          <span className="flex gap-2">
            <button className="button" autoFocus onClick={() => setAsks("kept")}>
              Keep it
            </button>
            <button className="button text-danger" onClick={() => void forget()}>
              Delete
            </button>
          </span>
        </div>
      )}
      {failed && (
        <p className="mt-1 text-sm text-danger" role="alert">
          Not deleted: {failed}.
        </p>
      )}
    </header>
  );
}

/** That its cell is suspended, and the way to have it go on. */
function Suspended({ store, task }: { store: Store; task: Task }) {
  const [failed, setFailed] = useState("");
  return (
    <div className="px-6 pb-2 text-sm max-md:px-4 compact:px-4 compact:pb-1">
      <p>
        Its cell is suspended, as one that does nothing for a while is. It keeps all it had, and is
        ended if nobody has it go on.
      </p>
      <button
        className="button mt-1.5"
        onClick={() => void store.server.wake(task.id).catch((e: unknown) => setFailed(reason(e)))}
      >
        Have it go on
      </button>
      {failed && (
        <p className="mt-1 text-danger" role="alert">
          {failed}
        </p>
      )}
    </div>
  );
}

function begin(store: Store) {
  store.go(NEW);
  focusBox();
}

/** Goes `by` tasks down the list. */
function move(store: Store, by: number) {
  const rows = store.rows();
  const at = rows.findIndex((t) => t.id === store.current);
  const next = rows[at < 0 ? 0 : at + by];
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
      const news = store.rows().find((t) => store.news(t));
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
  const news = store.rows().filter((t) => store.news(t)).length;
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
        {store.link === "outside" && store.server.guest ? "" : SAID[store.link]}
      </p>
      {store.link === "outside" && store.server.guest && <Enter store={store} />}
      {!blank && (
        <div className="flex min-h-0 flex-1 max-md:flex-col">
          <Bar store={store} />
          <Side store={store} />
          <main
            className={`flex min-h-0 min-w-0 flex-1 flex-col ${store.list ? "max-md:hidden" : ""} ${
              task || store.view !== "task" ? "" : "justify-center compact:justify-end"
            }`}
          >
            {store.view === "cell" ? (
              <Maker store={store} />
            ) : store.view === "groups" ? (
              <Groups store={store} />
            ) : store.view === "people" ? (
              <People store={store} />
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
                <Family key={`family ${task.id}`} store={store} task={task} />
                <Little store={store} task={task} />
                {task.bare && !task.designer && (
                  <p className="px-6 pb-2 text-sm text-muted max-md:px-4 compact:px-4 compact:pb-1">
                    Its agent has no tools: it can only talk.
                  </p>
                )}
                {task.made && (
                  <p className="px-6 pb-2 text-sm text-muted max-md:px-4 compact:px-4 compact:pb-1">
                    What this cell prints. Nothing is written to it.
                  </p>
                )}
                {task.state === "suspended" && <Suspended store={store} task={task} />}
                {store.open(task.id).files ? (
                  <Files key={task.id} store={store} task={task} />
                ) : (
                  <Conversation key={task.id} store={store} task={task} />
                )}
              </>
            ) : (
              <h1 className="p-4 text-center text-2xl compact:text-xl">
                {store.fresh ? "What should we do?" : "There is no task."}
              </h1>
            )}
            {store.view === "task" && !task?.made && (task || store.fresh) && (
              <Box store={store} task={task} />
            )}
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
