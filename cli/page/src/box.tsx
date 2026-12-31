import { useEffect, useRef, useState } from "react";
import { type Mine, NEW, type Store } from "./store.ts";
import { Choose } from "./models.tsx";
import type { Task } from "./server.ts";

export function focusBox() {
  // After what was asked for with it is drawn.
  setTimeout(() => document.getElementById("message")?.focus());
}

/** Messages of a new task that did not arrive: there is no task to show
 * them in. */
function Lost({ store, mine }: { store: Store; mine: Mine }) {
  return (
    <div className="mb-3 rounded-lg bg-hover px-3.5 py-2">
      <p className="wrap-anywhere whitespace-pre-wrap">{mine.text}</p>
      <Unsent why={mine.failed} again={() => store.say(NEW, mine.text, mine)} />
    </div>
  );
}

/** Says that a message was not sent, with a way to send it. */
export function Unsent({ why, again }: { why?: string; again?: () => void }) {
  if (why === undefined) return null;
  return (
    <p className="text-sm text-danger">
      Not sent: {why}.{" "}
      {again && (
        <button className="cursor-pointer underline" onClick={again}>
          Send again
        </button>
      )}
    </p>
  );
}

/** Stops the answer of a task. */
function Stop({ store, task }: { store: Store; task: Task }) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string>();
  return (
    <>
      {failed && (
        <span className="self-center text-sm text-danger" role="alert">
          Not stopped: {failed}.
        </span>
      )}
      <button
        type="button"
        className="grid size-9 cursor-pointer place-items-center rounded-lg hover:bg-hover compact:size-7.5 compact:rounded-md"
        aria-label="Stop"
        title="Stop this answer"
        disabled={busy}
        onClick={async () => {
          setBusy(true);
          setFailed(await store.stop(task.id));
          setBusy(false);
          focusBox();
        }}
      >
        <svg className="size-4" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
          <rect x="3" y="3" width="10" height="10" rx="2" />
        </svg>
      </button>
    </>
  );
}

export function Box({ store, task }: { store: Store; task?: Task }) {
  const open = store.open(store.current);
  const text = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (store.current === NEW) text.current?.focus();
  }, [store]);
  if (task?.state === "ended") return null;
  return (
    <div className="mx-auto mb-4 w-full max-w-3xl px-4 compact:mb-2 compact:max-w-[52rem]">
      {!task && open.mine.map((mine) => <Lost key={mine.key} store={store} mine={mine} />)}
      {!task && <Choose store={store} />}
      <form
        className="flex items-end gap-1.5 rounded-xl border border-line p-1.5 focus-within:border-edge compact:rounded-lg compact:p-1"
        onSubmit={(e) => {
          e.preventDefault();
          store.send();
          text.current?.focus();
        }}
      >
        <textarea
          ref={text}
          id="message"
          className="field-sizing-content max-h-40 min-h-9 flex-1 resize-none px-2.5 py-1.5 outline-none placeholder:text-muted max-md:text-base compact:min-h-7.5 compact:px-2 compact:py-1"
          rows={1}
          enterKeyHint="send"
          aria-label="Message"
          placeholder="Message"
          value={open.draft}
          onChange={(e) => store.write(store.current, e.target.value)}
          onKeyDown={(e) => {
            if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing) return;
            e.preventDefault();
            store.send();
          }}
        />
        {task?.stop && <Stop key={task.id} store={store} task={task} />}
        <button
          className="grid size-9 cursor-pointer place-items-center rounded-lg bg-accent text-on-accent compact:size-7.5 compact:rounded-md"
          aria-label="Send"
        >
          <svg
            className="size-4"
            viewBox="0 0 16 16"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.8"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M8 13V3M3.5 7.5 8 3l4.5 4.5" />
          </svg>
        </button>
      </form>
    </div>
  );
}
