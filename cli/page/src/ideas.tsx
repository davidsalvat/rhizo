import { type ReactNode, useState } from "react";
import { focusBox } from "./box.tsx";
import type { Store } from "./store.ts";
import type { Task } from "./server.ts";

/** How many are tried at once. */
const LEAST = 2;
const MOST = 6;

/** Whether several ideas can be tried from `task` now. */
export function canTry(store: Store, task?: Task): task is Task {
  return (
    task?.state === "idle" && !task.designer && !task.of && store.ideas(task.id, false).length === 0
  );
}

const icon = {
  className: "size-3.5 shrink-0",
  viewBox: "0 0 16 16",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: "1.5",
  strokeLinecap: "round",
  strokeLinejoin: "round",
  "aria-hidden": true,
} as const;

/** One line that parts in two. */
export function Branches() {
  return (
    <svg {...icon}>
      <path d="M8 14V9M8 9C8 6.5 3.5 7 3.5 3M8 9c0-2.5 4.5-2 4.5-6M1.5 5l2-2 2 2M10.5 5l2-2 2 2" />
    </svg>
  );
}

function Check() {
  return (
    <svg {...icon}>
      <path d="M3 8.5 6.5 12 13 4.5" />
    </svg>
  );
}

function Back() {
  return (
    <svg {...icon}>
      <path d="M6 3 2.5 6.5 6 10M2.5 6.5H10a3.5 3.5 0 0 1 0 7H7" />
    </svg>
  );
}

/** The box, for several ideas at once. */
export function Ideas({ store, task }: { store: Store; task: Task }) {
  const [failed, setFailed] = useState<string>();
  const [busy, setBusy] = useState(false);
  const texts = store.open(task.id).ideas ?? [];
  const change = (to: string[]) => store.setIdeas(task.id, to);
  const over = () => {
    store.setIdeas(task.id, undefined);
    focusBox();
  };
  return (
    <form
      className="rounded-xl border border-line p-3 focus-within:border-edge compact:rounded-lg compact:p-2"
      aria-label="Several ideas"
      onKeyDown={(e) => e.key === "Escape" && over()}
      onSubmit={async (e) => {
        e.preventDefault();
        setBusy(true);
        const why = await store.tryIdeas(task.id);
        if (why === undefined) return focusBox();
        setFailed(why);
        setBusy(false);
      }}
    >
      <p className="mb-2 text-sm text-muted">
        Each idea is tried in a copy of this task, with what was said and its files.
        {!task.bare &&
          !task.keeps &&
          " What snippets kept, variables and files of their own, is not copied."}{" "}
        Then you go on with one.
      </p>
      {texts.map((text, i) => (
        <textarea
          // They are only added at the end.
          key={i}
          className="mb-1.5 field-sizing-content block max-h-40 min-h-9 w-full resize-none rounded-lg border border-line px-2.5 py-1.5 outline-none placeholder:text-muted focus:border-edge max-md:text-base compact:min-h-7.5 compact:px-2 compact:py-1"
          rows={1}
          autoFocus={i === (texts[0] ? 1 : 0)}
          aria-label={`Idea ${i + 1}`}
          placeholder={`Idea ${i + 1}`}
          value={text}
          onChange={(e) => change(texts.with(i, e.target.value))}
        />
      ))}
      <div className="flex flex-wrap items-center gap-2 text-sm">
        {texts.length < MOST && (
          <button type="button" className="button" onClick={() => change([...texts, ""])}>
            Another idea
          </button>
        )}
        <span className="flex-1" />
        <button type="button" className="button" onClick={over}>
          Cancel
        </button>
        <button
          className="button flex items-center gap-1.5 enabled:bg-accent enabled:text-on-accent enabled:hover:bg-accent disabled:text-muted"
          disabled={busy || texts.filter((t) => t.trim()).length < LEAST}
        >
          <Branches />
          Try them
        </button>
      </div>
      {failed && (
        <p className="mt-1.5 text-sm text-danger" role="alert">
          Not tried: {failed}.
        </p>
      )}
    </form>
  );
}

function Does({
  name,
  does,
  children,
}: {
  name: string;
  does: () => Promise<string | undefined>;
  children: ReactNode;
}) {
  const [failed, setFailed] = useState<string>();
  return (
    <>
      <button
        className="button flex shrink-0 items-center gap-1.5"
        onClick={async () => {
          const why = await does();
          setFailed(why);
          if (why === undefined) focusBox();
        }}
      >
        {children}
        {name}
      </button>
      {failed && (
        <span className="text-danger" role="alert">
          Not done: {failed}.
        </span>
      )}
    </>
  );
}

/** What a task has to do with others: the ideas tried from it, the task it is
 * an idea of, or what was set aside. */
export function Family({ store, task }: { store: Store; task: Task }) {
  const [trying, aside] = [store.ideas(task.id, false), store.ideas(task.id, true)];
  const of = task.of && store.task(task.of);
  const at = "px-6 pb-2 text-sm text-muted max-md:px-4 compact:px-4 compact:pb-1";
  if (of && task.aside)
    return (
      <div className={`${at} flex flex-wrap items-center gap-2`}>
        <p>
          Set aside for “{of.name}”. It goes when there are 16 newer, or the VM needs its memory.
        </p>
        <Does name="Bring back" does={() => store.bringBack(task.id)}>
          <Back />
        </Does>
      </div>
    );
  if (of)
    return (
      <div className={`${at} flex flex-wrap items-center gap-2`}>
        <p>
          An idea of “{of.name}”. If you go on with it, that task and its other ideas are set aside:
          they can be brought back, until there are 16 newer or the VM needs their memory.
        </p>
        <Does name="Use this one" does={() => store.use(task.id)}>
          <Check />
        </Does>
      </div>
    );
  return (
    <>
      {trying.length > 0 && (
        <p className={at}>
          Ideas are being tried from here. Open one, and use the one you want to go on with.
        </p>
      )}
      {aside.length > 0 && (
        <details className={at}>
          <summary className="cursor-pointer">{aside.length} set aside</summary>
          <ul className="mt-1 max-h-40 overflow-y-auto">
            {aside.map((one) => (
              <li key={one.id}>
                <button
                  className="max-w-full cursor-pointer truncate py-0.5 underline"
                  onClick={() => store.go(one.id)}
                >
                  {one.name}
                </button>
              </li>
            ))}
          </ul>
        </details>
      )}
    </>
  );
}
